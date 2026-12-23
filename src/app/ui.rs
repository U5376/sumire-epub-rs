//! egui 界面：书架、工具栏、目录树、设置、阅读画布（tiny-skia 纹理）。

use std::sync::Arc;

use egui::{pos2, vec2, Align, Color32, FontData, FontDefinitions, FontFamily, Key, Layout, Pos2, Rect, RichText, Sense};

use crate::app::App;
use crate::epub::TocNode;
use crate::library::SortMode;
use crate::reader::{self, Zone};
use crate::render::{theme, Frame};
use crate::settings::{
    FONT_SIZE_MAX, FONT_SIZE_MIN, INDENT_MAX, INDENT_MIN, PAD_STEP, PAD_X_MAX, PAD_X_MIN,
    PAD_Y_MAX, PAD_Y_MIN, PARA_GAP_MAX, PARA_GAP_MIN, SPACING_MAX, SPACING_MIN, TYPO_PRESETS,
    TYPO_SLOTS, UI_SCALE_MAX, UI_SCALE_MIN, ZONE_MAX, ZONE_MIN,
};

/// 排版滑条「停手」判定：最后一次改动之后安静这么久，才认为拖动结束，
/// 由后台线程把新排版的当前页画出来替换画布（拖动中只排当前页一张）。
const TYPO_SETTLE: f64 = 0.12;
/// 排版改动后 UI 线程最多等这么久：后台还没交出成品（画崩 / 线程不在）就同步兜底画一次。
/// 只兜底一次，之后的帧继续等缓存命中，避免退回「每帧同步整页绘制」的老路。
const TYPO_DEFER: f64 = 0.35;
/// 翻页滑入动画时长（秒）。
const ANIM_SECS: f64 = 0.22;
/// 设置面板的页数（0 阅读设置：亮度/字号字体/翻页动画/主题；1 排版：预设+细项；
/// 2 手势：上滑返回书架）。
const PANEL_PAGES: usize = 3;
/// 翻页手势松手后补完（或回弹）的时长（秒）。
/// 0.24 秒偏急，纸页还没「落下去」就已经换页了；0.28 配合三次缓出，
/// 前段快、尾段慢，连点时每次都能看清一次完整的翻页。
const FLIP_SECS: f64 = 0.28;
/// 进度条跳转后浮窗（带返回按钮）保留的时长（秒）。
const SEEK_BACK_SECS: f64 = 3.0;
/// 翻页手势判定：横向位移超过该值才进入跟手翻页（逻辑像素）。
const FLIP_SLOP: f32 = 10.0;
/// 一次按压内换向的判定距离（逻辑像素）。手指拖回起手点再反向拉出这么远就换向。
/// 比 `FLIP_SLOP` 小得多：换向只是「接着跟手」，不必重新起手，
/// 否则拖回原位后要空走 10px 页面才重新跟上，就是那一下不跟手。
const FLIP_BACK_SLOP: f32 = 2.0;
/// 竖向手势判定：纵向位移超过该值才起手上下拖动（逻辑像素）。
const V_DRAG_SLOP: f32 = 12.0;
/// 手势方向锁的斜率阈值：横 / 竖位移比达到 1.8 倍才认定方向，
/// 斜着划时两个方向都不算，页面保持不动，避免「横向翻页顺手弹一下」。
const AXIS_RATIO: f32 = 1.8;
/// 翻页手势判定：松手时越过页宽的该比例即完成翻页。
/// 0.22 要拖走近半屏才翻，而点击本身就能翻页，拖动这么长很反直觉；
/// 0.12 是「拖过一小段就认」的手感，剩下的由快速轻扫的速度豁免兜住。
const FLIP_COMMIT: f32 = 0.12;
/// 邻页纹理序号：同名纹理会被 egui 判重，这里保证每次渲染名字唯一。
static FLIP_TEX_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// 返回书架时画布下滑淡出时长（秒）。
const EXIT_SECS: f64 = 0.26;
/// 书签手势提示动画时长（秒）。
const MARK_SECS: f64 = 1.4;
/// 复制等轻提示浮窗的停留时长（秒），到时自动淡出消失。
const TOAST_SECS: f64 = 1.2;
/// 侧边栏抽屉滑入动画时长（秒）。
const DRAWER_SECS: f64 = 0.22;
/// 设置面板展开 / 收起与切页补完动画时长（秒）。
const PANEL_SECS: f32 = 0.16;
/// 书架长按弹出操作菜单的判定时长（秒）。
const SHELF_LONG_SECS: f64 = 0.55;
/// 书架拖动排序后各格滑到新位置的动画时长（秒）。
const SHELF_SLIDE_SECS: f64 = 0.22;

/// 阅读菜单（顶栏 / 进度条 / 工具栏 / 设置面板）里可触发的动作。
#[derive(Clone)]
enum BarAct {
    Back,
    Toc,
    Search,
    Pin,
    /// 打开设置面板并切到指定页（0 亮度主题 / 1 字号排版 / 2 翻页操作）。
    Panel(usize),
    /// 设置面板切页。
    Page(usize),
    /// 打开「自定义排版」弹窗（面板里只放按钮，细项滑条搬进弹窗，翻页时不误触）。
    TypoCustomOpen,
    /// 套用第 i 套已保存的自定义排版方案。
    TypoSlot(u8),
    ChPrev,
    ChNext,
    Bright(f32),
    Font(f32),
    /// 套用第 i 档排版预设（紧凑 / 标准 / 宽松）。
    Preset(u8),
    /// 系统亮度按钮：开启时忽略亮度滑条，跟随系统亮度。
    SysBright(bool),
    Theme(u8),
    /// 选择夜间主题（独立于日间主题表）。
    NightTheme(u8),
    /// 日间 / 夜间模式切换。
    Night(bool),
    Anim(u8),
    SwipeBack,
    /// 左右翻页热区占画布宽度的比例。
    Zone(f32),
    /// 界面整体缩放。
    UiScale(f32),
    /// 选择字体（空串表示「自动」）。
    FontPick(String),
}

const UI_STACK: &[&str] = &[
    "Microsoft YaHei UI",
    "Microsoft YaHei",
    "SimSun",
    "Noto Sans CJK SC",
    "Source Han Sans SC",
    "Meiryo",
    "MS Gothic",
    "Segoe UI",
];

/// 目录/界面里出现的 emoji、符号字形的回退字体（系统字体，按优先级）。
const EMOJI_STACK: &[&str] = &[
    "Segoe UI Emoji",
    "Segoe UI Symbol",
    "Noto Color Emoji",
    "Noto Emoji",
    "Apple Color Emoji",
    "Symbola",
];

/// 把一个系统字体族注册进 egui 的字体表（`at` 为在 Proportional 回退链里的插入位置）。
fn add_ui_family(
    defs: &mut FontDefinitions,
    db: &fontdb::Database,
    family: &str,
    key: &str,
    at: Option<usize>,
    seen: &mut Vec<(fontdb::ID, String)>,
) -> Option<String> {
    let id = db.query(&fontdb::Query {
        families: &[fontdb::Family::Name(family)],
        ..Default::default()
    })?;
    // 同一字面只登记一份字体数据：设置里选的正文族常常和界面栈首个族是同一个
    // （微软雅黑 / Microsoft YaHei UI 各 18MB），重复登记等于把字体文件复制两遍。
    let key = match seen.iter().find(|(i, _)| *i == id) {
        Some((_, k)) => k.clone(),
        None => {
            // 用 mmap 共享字体字节，界面字体不拷一份进堆：微软雅黑 18MB
            // 拷进来后正文渲染还要再拷一份，映射后两处共读同一份只读页。
            let (blob, index) = crate::render::glyph::shared_blob(db, id)?;
            if !crate::render::glyph::has_outline(blob.as_ref().as_ref(), index) {
                return None;
            }
            crate::mem_stage(&format!("UI 字体 {family} 映射 {}MB", blob.as_ref().as_ref().len() >> 20));
            defs.font_data
                .insert(key.to_string(), Arc::new(FontData::from_blob(blob, index)));
            seen.push((id, key.to_string()));
            key.to_string()
        }
    };
    let fam = defs
        .families
        .entry(FontFamily::Proportional)
        .or_default();
    match at {
        Some(i) if i <= fam.len() => fam.insert(i, key.clone()),
        _ => fam.push(key.clone()),
    }
    Some(key)
}

pub fn install_fonts(ctx: &egui::Context, db: &fontdb::Database, preferred: Option<&str>) {
    // 每次安装都给字体表起一组新的内部键名：egui 的 `set_fonts` 在发现新旧定义
    // 完全相等时会直接跳过、不重建字体。安卓切后台回来会丢掉旧的 TextureStore
    // 并新建一个空的，字体若没重建，新存储里就永远没有字体图集纹理（egui 也不会
    // 再发整张图集），界面文字全变成色块乱码。换了键名就保证定义必不相等。
    static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let gen = GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut defs = FontDefinitions::default();
    let mut seen: Vec<(fontdb::ID, String)> = Vec::new();
    let mut at = 0usize;
    // 设置里选定的正文字体优先用于界面，保证 UI 与正文观感一致。
    // 它自己带 CJK 字形时（微软雅黑这类）就不再挂第二份 CJK 回退字体，
    // 两个 18MB 的字面同时进界面字体表纯属白占内存。
    let mut cjk_ready = false;
    if let Some(f) = preferred.filter(|f| !f.is_empty()) {
        let id = db.query(&fontdb::Query {
            families: &[fontdb::Family::Name(f)],
            ..Default::default()
        });
        cjk_ready = id.is_some_and(|id| crate::render::glyph::has_cjk(db, id));
        if let Some(key) = add_ui_family(&mut defs, db, f, &format!("ui-pref-{gen}"), Some(0), &mut seen) {
            defs.families
                .entry(FontFamily::Monospace)
                .or_default()
                .push(key);
            at = 1;
        }
    }
    if !cjk_ready {
        if let Some(fam) = UI_STACK.iter().find(|f| {
            db.query(&fontdb::Query {
                families: &[fontdb::Family::Name(f)],
                ..Default::default()
            })
            .is_some()
        }) {
            if let Some(key) = add_ui_family(&mut defs, db, fam, &format!("ui-cjk-{gen}"), Some(at), &mut seen) {
                defs.families
                    .entry(FontFamily::Monospace)
                    .or_default()
                    .push(key);
                at += 1;
            }
        }
    }
    for (i, emoji) in EMOJI_STACK.iter().enumerate() {
        let key = format!("ui-emoji-{i}-{gen}");
        if add_ui_family(&mut defs, db, emoji, &key, Some(at), &mut seen).is_some() {
            at += 1;
        }
    }
    ctx.set_fonts(defs);
}

/// 图片放大查看状态（长按图片打开，可缩放 / 原尺寸 / 适配窗口）。
pub struct Zoom {
    pub tex: Option<egui::TextureHandle>,
    /// 当前纹理对应的图像像素尺寸（显示尺寸一变就按原图重采样）。
    pub tex_size: (u32, u32),
    /// 原图（预乘 RGBA）。缩放时用它重采样，任何倍率都跟正文插图同一套算法，
    /// 而不是把整张原图丢给 GPU 缩（三重线性缩图会明显发糊）。
    pub src: tiny_skia::Pixmap,
    pub natural: (u32, u32),
    pub scale: f32,
    pub fit: bool,
    pub offset: egui::Vec2,
    /// 底部工具条显示截止时间（鼠标静止数秒后自动隐藏）。
    pub ui_until: f64,
}

/// 翻页手势的实时状态：跟手位移 + 松手补完动画 + 邻页纹理。
pub struct Flip {
    /// 翻页方向：1 = 下一页（向左拖），-1 = 上一页（向右拖）。
    pub dir: i8,
    /// 当前位移（逻辑像素；与 dir 同向为正，已做阻尼）。
    pub dx: f32,
    /// 松手补完动画：(起始位移, 起始时间, 目标位移, 时长秒)。
    /// 时长按「还剩多少没走完」缩短：拖到九成再松手，补完的那一下几乎立刻到位。
    pub release: Option<(f32, f64, f32, f64)>,
    /// 邻页纹理（本次手势内缓存，避免每帧重渲染）。
    pub tex: Option<egui::TextureHandle>,
    /// 反方向的邻页纹理：一次按压里左右来回拖时，换方向直接换这一张，
    /// 不用丢掉整个手势状态再重新整页渲染（那一下就是来回拖的卡顿来源）。
    pub alt: Option<egui::TextureHandle>,
    /// 正在等后台解码插图的那一页：(缓存键, 当时的插图交付代数)。
    /// 代数一变就说明新图落地，可以重画；等图期间不再逐帧重排正文。
    pub wait: Option<(u64, u64)>,
    /// 手势起手时的页码：落位时页码已变（滚轮 / 快捷键翻页）就不重复翻页。
    pub from: usize,
    /// 跳章目标（菜单里的上一章 / 下一章）：落位时直接跳该章首页。
    /// None 表示普通翻页（go_next / go_prev，章末章首自动跨章）。
    pub target: Option<usize>,
    /// 折痕拱起的位置：手指落在页面上的高度占比（0 顶边、1 底边）。
    /// 跟手时随手指高度更新，点按翻页固定在中线。
    pub apex: f32,
}

/// 划线笔记浮窗的编辑状态（区间 + 附注 + 该条划线的颜色与样式）。
#[derive(Clone, Debug)]
pub struct NoteEdit {
    pub a: usize,
    pub b: usize,
    pub text: String,
    pub color: [u8; 3],
    pub style: u8,
    /// 浮窗开出来时对应的那条已有划线的区间；没压着任何划线（全新划线）为 None。
    pub seed: Option<(usize, usize)>,
    /// 附注是否属于这条划线、跟着区间一起走：点划线开出来的编辑为 true（微调区间
    /// 仍算同一条划线）；长按开出来的新划线为 false（区间一变就是另一段文字，
    /// 沿用的旧附注不能跟着记进新划线）。
    pub carried: bool,
}

/// 选区手柄：起点 / 终点。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SelHandle {
    Start,
    End,
}

fn accent(th: theme::Theme) -> Color32 {
    if th.dark {
        Color32::from_rgb(0x8a, 0xb4, 0xf8)
    } else {
        Color32::from_rgb(0x3f, 0x6a, 0xb8)
    }
}

/// 在给定底色上选一个能看清的字色：优先用主题字色，对比度不够就反过来取
/// 深底配浅字 / 浅底配深字。夜间主题的 `fg` 本来就贴近底色（#333 画在 #000 上），
/// 直接拿来画页眉页脚会「看不见」。
fn ink_on(bg: Color32, prefer: Color32) -> Color32 {
    let lum = |c: Color32| 0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32;
    let (lp, lb) = (lum(prefer), lum(bg));
    if (lp - lb).abs() >= 70.0 {
        prefer
    } else if lb < 128.0 {
        Color32::from_rgb(0xE6, 0xE6, 0xE6)
    } else {
        Color32::from_rgb(0x33, 0x33, 0x33)
    }
}

/// 设置页里「左侧标签 + 右侧数值」的一行滑条。
fn slider_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    step: f64,
) -> bool {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(13.5));
        let mut changed = false;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            changed = ui
                .add_sized(
                    [190.0, 22.0],
                    egui::Slider::new(value, range).step_by(step),
                )
                .changed();
        });
        changed
    })
    .inner
}

/// 设置页里「左侧标签 + 右侧数值」的一行滑条（百分比显示）。
fn slider_row_pct(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    step: f64,
    decimals: usize,
) -> bool {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(13.5));
        let mut changed = false;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            changed = ui
                .add_sized(
                    [190.0, 22.0],
                    egui::Slider::new(value, range)
                        .step_by(step)
                        .custom_formatter(move |n, _| format!("{:.*}%", decimals, n * 100.0)),
                )
                .changed();
        });
        changed
    })
    .inner
}

/// 橡皮筋阻尼：位移越大越吃力，永远拉不过上限（iReader 式过伸手感）。
fn rubber(d: f32) -> f32 {
    const CAP: f32 = 120.0;
    let a = d.abs();
    if a < 0.01 {
        return 0.0;
    }
    d.signum() * (CAP * a / (a + CAP))
}

/// 仿真翻页的折痕横坐标：仿书页的右页，一律从右边缘整片翻起，折痕整体是一道竖线，
/// 进度到 1 时扫到对边，翻完不留残页。往左翻就是这一动作的反向（从左边扫回来）。
fn fold_x(rect: Rect, dir: i8, p: f32) -> f32 {
    let a = p.clamp(0.0, 1.0);
    if dir > 0 {
        rect.right() - a * rect.width()
    } else {
        rect.left() + a * rect.width()
    }
}


/// 字体族列表（按 family 去重；用户 fonts 文件夹里的字体排最上面，其余按字母序）。
pub fn font_families(db: &fontdb::Database) -> Vec<String> {
    // 用户字体目录（sumire-epub-rs/fonts 等）里加载进来的字体：来源文件路径落在这些目录下。
    let dirs = crate::settings::fonts_dirs();
    let is_user = |f: &fontdb::FaceInfo| -> bool {
        match &f.source {
            fontdb::Source::File(p) => dirs.iter().any(|d| p.starts_with(d)),
            _ => false,
        }
    };
    let mut user: Vec<String> = Vec::new();
    let mut sys: Vec<String> = Vec::new();
    for f in db.faces() {
        let target = if is_user(f) { &mut user } else { &mut sys };
        for (n, _lang) in &f.families {
            if n.is_empty() || n.starts_with('.') {
                continue;
            }
            if !target.iter().any(|x| x == n) {
                target.push(n.clone());
            }
        }
    }
    // 同名的族两边都有时只留用户字体这一项（用户放进去的就是想优先用/看到的那款）。
    sys.retain(|n| !user.iter().any(|u| u == n));
    user.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    sys.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    user.extend(sys);
    user
}

fn canvas_key(
    r: &reader::Reader,
    theme_key: u16,
    hl: &[(usize, usize, [u8; 3], u8, bool)],
    scale: f32,
) -> u64 {
    page_key(r, r.scroll, r.sel, theme_key, hl, scale)
}

/// 任意一页的画布缓存键：`scroll` / `sel` 由调用方指定，
/// 这样预渲染邻页与实时绘制当前页能共用同一套键（命中即复用纹理）。
fn page_key(
    r: &reader::Reader,
    scroll: f32,
    sel: Option<(usize, usize)>,
    theme_key: u16,
    hl: &[(usize, usize, [u8; 3], u8, bool)],
    scale: f32,
) -> u64 {
    page_key_of(
        r.chapter,
        r.layout.lines.len(),
        scroll,
        r.w,
        r.h,
        r.pad_x_px(),
        r.spacing,
        sel,
        theme_key,
        hl,
        scale,
        r.typo_epoch(),
    )
}

/// 按「章节 + 行数 + 滚动 + 视口」组缓存键：预载邻章的页面纹理时当前章还没切过去，
/// 只能拿预载版面的行数当参数，因此把组键逻辑单独抽出来共用。
/// 排版代数 `epoch` 一并入键：段距 / 上下边距这些不在几何参数里的排版项
/// 也靠它区分，改了参数后旧代数画出的纹理不会错误命中。
#[allow(clippy::too_many_arguments)]
fn page_key_of(
    chapter: usize,
    lines: usize,
    scroll: f32,
    w: f32,
    h: f32,
    pad_x: f32,
    spacing: f32,
    sel: Option<(usize, usize)>,
    theme_key: u16,
    hl: &[(usize, usize, [u8; 3], u8, bool)],
    scale: f32,
    epoch: u64,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hh = std::collections::hash_map::DefaultHasher::new();
    epoch.hash(&mut hh);
    chapter.hash(&mut hh);
    ((scroll * 4.0) as i64).hash(&mut hh);
    ((w * 2.0) as i64).hash(&mut hh);
    ((h * 2.0) as i64).hash(&mut hh);
    ((pad_x * 1000.0) as i64).hash(&mut hh);
    ((spacing * 100.0) as i64).hash(&mut hh);
    ((scale * 100.0) as i64).hash(&mut hh);
    sel.hash(&mut hh);
    lines.hash(&mut hh);
    hl.hash(&mut hh);
    theme_key.hash(&mut hh);
    hh.finish()
}

/// 邻章要落的那一页：章节号、缓存键、页顶滚动量与行区间。
/// 预载邻章纹理和跨章跟手翻页露出的邻页都用它，保证两边算出的键完全一致。
struct ChapterPage {
    ch: usize,
    key: u64,
    top: f32,
    range: Option<(usize, usize)>,
    hl: Vec<(usize, usize, [u8; 3], u8, bool)>,
}

/// 选区手柄的命中半径与显示半径（点）。
/// 命中半径要比显示半径大一圈：手柄只有 5.5 点，按「看得见的大小」去命中
/// 手指稍微偏一点就判不到，拖动会直接失败（表现为按手柄没反应、浮窗反而被关掉）。
const HANDLE_HIT: f32 = 26.0;
const HANDLE_R: f32 = 5.5;

/// 拖动选区手柄时在手指上方弹出的放大镜：直接放大画布纹理的局部区域。
/// 采用左右长条造型（横向比纵向宽），更贴合一行文字的阅读范围。
fn magnifier(p: &egui::Painter, tex: egui::TextureId, canvas: Rect, at: Pos2, acc: Color32) {
    const ZOOM: f32 = 2.2;
    const W: f32 = 150.0;
    const H: f32 = 58.0;
    let src_w = W / ZOOM;
    let src_h = H / ZOOM;
    let src_c = pos2(at.x, at.y - H * 0.12);
    let center = pos2(at.x, at.y - H * 2.0 - 16.0);
    let rect = Rect::from_center_size(center, vec2(W, H));
    let uv = |q: Pos2| {
        pos2(
            ((q.x - canvas.left()) / canvas.width()).clamp(0.0, 1.0),
            ((q.y - canvas.top()) / canvas.height()).clamp(0.0, 1.0),
        )
    };
    let uvr = Rect::from_min_max(
        uv(pos2(src_c.x - src_w * 0.5, src_c.y - src_h * 0.5)),
        uv(pos2(src_c.x + src_w * 0.5, src_c.y + src_h * 0.5)),
    );
    p.add(egui::Shape::Rect(
        egui::epaint::RectShape::new(
            rect,
            12.0,
            Color32::WHITE,
            egui::Stroke::NONE,
            egui::StrokeKind::Inside,
        )
        .with_texture(tex, uvr),
    ));
    // 中央竖线标记放大区域对应的字符位置。
    p.line_segment(
        [pos2(center.x, rect.top() + 6.0), pos2(center.x, rect.bottom() - 6.0)],
        egui::Stroke::new(1.5, acc),
    );
    p.rect_stroke(
        rect.expand(1.0),
        13.0,
        egui::Stroke::new(1.5, Color32::WHITE),
        egui::StrokeKind::Outside,
    );
    p.rect_stroke(
        rect.expand(2.5),
        14.0,
        egui::Stroke::new(1.0, Color32::from_black_alpha(70)),
        egui::StrokeKind::Outside,
    );
}

/// 划线预设色：iReader 7.4 `HighLighter` 里四个标记色的原值
/// （橙 `#ff7200` / 绿 `#56bb36` / 蓝 `#42a9f1` / 紫 `#a45fdf`），顺序照原版取色条。
const HL_PRESETS: [[u8; 3]; 4] = [
    [0xFF, 0x72, 0x00],
    [0x56, 0xBB, 0x36],
    [0x42, 0xA9, 0xF1],
    [0xA4, 0x5F, 0xDF],
];

/// 章节标题（取不到标题时用「未命名章节」，不再按章序号臆造「第 N 章」）。
fn chapter_name(r: &reader::Reader, ch: usize) -> String {
    let t = r.title_at(ch).trim();
    if t.is_empty() {
        "未命名章节".to_string()
    } else {
        t.to_string()
    }
}

/// 书签条目文案：章节名 + 本章页码（页码按当前排版现算，重绘后依然对得上）。
fn mark_label(r: &reader::Reader, off: usize) -> String {
    mark_label_at(r, r.chapter, r.chapter, off)
}

/// 指定章节书签的文案：同章时附页码，其他章节只有标题（页码需按该章排版另算）。
fn mark_label_at(r: &reader::Reader, cur: usize, ch: usize, off: usize) -> String {
    let title = chapter_name(r, ch);
    if ch == cur {
        format!("{title} · 第{}页", r.page_no_at(off).0)
    } else {
        title
    }
}

/// 侧边栏书签条目显示文案：标题按章节现取，同章书签的页码按当前排版现算。
fn mark_row_label(
    m: &crate::settings::Bookmark,
    cur: usize,
    r: Option<&reader::Reader>,
) -> String {
    match r {
        Some(rd) => mark_label_at(rd, cur, m.chapter, m.offset),
        None => {
            if m.label.is_empty() {
                "未命名章节".to_string()
            } else {
                m.label.clone()
            }
        }
    }
}

/// 从 `[a, b)` 里挖掉 `taken` 占用的区间，返回剩下最长的一段（并列取靠前的）。
/// 划线之间不能重叠，而选区可以重叠（选区还用来复制），提交前靠它把多出来的部分退掉。
fn longest_free_span(taken: &[(usize, usize)], a: usize, b: usize) -> Option<(usize, usize)> {
    let mut spans = vec![(a, b)];
    for &(ts, te) in taken {
        let mut rest = Vec::with_capacity(spans.len() + 1);
        for (s, e) in spans {
            if te <= s || e <= ts {
                rest.push((s, e));
                continue;
            }
            if s < ts {
                rest.push((s, ts));
            }
            if te < e {
                rest.push((te, e));
            }
        }
        spans = rest;
        if spans.is_empty() {
            return None;
        }
    }
    spans
        .into_iter()
        .reduce(|best, cur| if cur.1 - cur.0 > best.1 - best.0 { cur } else { best })
        .filter(|&(s, e)| e > s)
}

/// 笔记标识的点按外扩量（排版像素）：标识本身很小，四周各外扩这么多，
/// 命中区至少 [NOTE_HIT_MIN] 见方，手指才好点中；别扩太大，免得盖住邻近的文字。
const NOTE_HIT_PAD_X: f32 = 10.0;
const NOTE_HIT_PAD_Y: f32 = 10.0;
const NOTE_HIT_MIN: f32 = 26.0;

/// 上下过伸时露出的底衬：日间、夜间统一用夜间菜单同款的深灰。
/// 纸面挪开时一眼看得出是「背景」，日间也不会闪出一片浅灰。
const OVER_BG: Color32 = Color32::from_rgb(0x2C, 0x2C, 0x2C);

/// 点击划线尾端的笔记标识（仅带笔记的划线才有）打开对应笔记浮窗。
fn note_dots_at(
    list: &[crate::settings::Highlight],
    r: &reader::Reader,
    x: f32,
    y: f32,
) -> Option<(usize, usize)> {
    let yy = y + r.scroll;
    // 一段里可能挂着好几条带笔记的划线，标记位置各在各自划线末端：命中时取
    // 离点击点最近的那枚，否则会「沿用前面那条」的笔记内容与浮窗位置。
    list.iter()
        .filter(|h| h.chapter == r.chapter && !h.note.is_empty())
        .filter_map(|h| {
            let (bx, by, bw, bh) = crate::render::note_badge_rect(&r.layout, h.start, h.end)?;
            // 标识很小，点按区域补足到一个最小可点尺寸，别让小胶囊难点中。
            let (hx, hw) = (bx - NOTE_HIT_PAD_X, (bw + NOTE_HIT_PAD_X * 2.0).max(NOTE_HIT_MIN));
            let (hy, hh) = (by - NOTE_HIT_PAD_Y, (bh + NOTE_HIT_PAD_Y * 2.0).max(NOTE_HIT_MIN));
            if x >= hx && x <= hx + hw && yy >= hy && yy <= hy + hh {
                let d = (x - (hx + hw * 0.5)).abs() + (yy - (hy + hh * 0.5)).abs();
                Some((d, (h.start, h.end)))
            } else {
                None
            }
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, v)| v)
}

impl App {
    fn th(&self) -> theme::Theme {
        self.settings.theme()
    }

    /// 本帧真正生效的界面缩放。
    /// `set_zoom_factor` 要到下一帧开头才生效，改缩放的那一帧若直接用设置值，
    /// 排版宽度会按「新缩放 / 旧缩放」被放大一次再缩回：正文与插图会重排两遍、
    /// 肉眼就是抖一下。这里取 egui 已应用的那个缩放，保证
    /// 「点数 × 缩放 = 物理像素 / 系统像素比」恒定，缩放改变不触发重排。
    fn ui_zoom(&self) -> f32 {
        self.ctx.zoom_factor().clamp(UI_SCALE_MIN, UI_SCALE_MAX)
    }

    pub fn build_ui(&mut self, ui: &mut egui::Ui) {
        self.poll_library();
        self.poll_import();
        let ctx = ui.ctx().clone();
        // 界面缩放只在滑条松手后应用：拖动过程中逐帧改 zoom_factor 会让整屏反复重排、闪烁。
        if !self.show_settings {
            self.ui_scale_dragging = false;
        }
        if !self.ui_scale_dragging {
            ctx.set_zoom_factor(self.settings.ui_scale.clamp(UI_SCALE_MIN, UI_SCALE_MAX));
        }
        // 书架固定浅色控件风格：阅读主题只在阅读区生效，回到书架不跟着变暗。
        let dark = self.reader.is_some() && self.settings.is_dark();
        let mut visuals = if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        // 界面文字与正文同一套光栅化口径：正文用 ab_glyph 取未微调的轮廓、
        // 由 tiny-skia 按覆盖率抗锯齿直接填充；egui 默认的三项则相反——
        // 字体微调把笔画吸附到像素网格（CJK 小字号下笔画被挪位、互相粘连），
        // 亚像素分箱为同一字形缓存四份半像素版本（采样发糊），
        // 夜间模式的颜色映射又把灰度整体加粗。三者叠加就是「标题像连字、
        // 清晰度和正文完全不同」的来源，这里全部关掉。
        visuals.text_options.font_hinting = false;
        visuals.text_options.subpixel_binning = false;
        visuals.text_options.color_transfer_function = egui::epaint::FontColorTransferFunction::Off;
        ctx.set_visuals(visuals);
        ctx.all_styles_mut(|s| {
            s.animation_time = 0.2;
            // egui 0.38 默认允许在 Label 上拖选文字：在设置窗口里拖滑条、拖标题栏
            // 会顺手把旁边的标签选成蓝色高亮，看起来像「误触选中文本」。
            // 正文选字是我们自己实现的，这里一律关掉 egui 的标签选择。
            s.interaction.selectable_labels = false;
            s.interaction.multi_widget_text_select = false;
        });

        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if self.import.is_some() {
                self.import = None;
            } else if self.show_typo_custom {
                self.show_typo_custom = false;
            } else if self.show_panel {
                self.show_panel = false;
            } else if self.show_settings {
                self.show_settings = false;
            } else if self.show_search {
                self.show_search = false;
            } else if self.menu.is_some() {
                self.menu = None;
            } else if self.zoom.is_some() {
                self.zoom = None;
            } else if self.bars_hidden {
                self.bars_hidden = false;
            } else if let Some(r) = &mut self.reader {
                if r.sel.is_some() {
                    r.sel = None;
                    r.anchor = None;
                    self.canvas_key = None;
                } else {
                    self.sidebar = false;
                }
            } else {
                self.sidebar = false;
            }
        }

        if self.reader.is_some() {
            self.reader_keys(&ctx);
        }

        if self.reader.is_none() {
            self.shelf(ui);
        } else {
            self.reader_ui(ui);
        }

        self.settings_window(&ctx);
        self.import_window(&ctx);
        self.delete_window(&ctx);
        self.typo_custom_popup(&ctx);
        self.note_window(&ctx);
        self.note_peek_popup(&ctx);
        self.aside_popup(&ctx);
        self.error_toast(&ctx);
        self.context_menu(&ctx);
        self.drag_overlay(&ctx);
    }

    fn reader_keys(&mut self, ctx: &egui::Context) {
        if ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        // 设置 / 搜索窗口开着时不响应翻页快捷键：在窗口里按方向键不该顺手翻页。
        if self.show_settings || self.show_search {
            return;
        }
        let mut next = false;
        let mut prev = false;
        let mut copy = false;
        let mut find = false;
        let mut immersive = false;
        let mut bookmark = false;
        ctx.input(|i| {
            if i.key_pressed(Key::PageDown) || i.key_pressed(Key::ArrowRight) {
                next = true;
            }
            if i.key_pressed(Key::PageUp) || i.key_pressed(Key::ArrowLeft) {
                prev = true;
            }
            if i.key_pressed(Key::ArrowDown) {
                next = true;
            }
            if i.key_pressed(Key::ArrowUp) {
                prev = true;
            }
            if i.key_pressed(Key::Space) {
                if i.modifiers.shift {
                    prev = true;
                } else {
                    next = true;
                }
            }
            if i.key_pressed(Key::C) && i.modifiers.command {
                copy = true;
            }
            if i.key_pressed(Key::F) && i.modifiers.command {
                find = true;
            }
            if i.key_pressed(Key::B) && i.modifiers.command {
                bookmark = true;
            }
            if i.key_pressed(Key::F11) {
                immersive = true;
            }
        });
        if bookmark {
            if let Some(r) = &self.reader {
                let off = match r.sel {
                    Some((a, _)) => a,
                    _ => r.top_offset(),
                };
                let key = self.cur_key.clone();
                let label = mark_label(r, off);
                self.marks.add(&key, r.chapter, off, label);
                self.error = Some("已添加书签".to_string());
            }
        }
        if find {
            self.show_search = true;
            self.search_dirty = true;
        }
        if immersive {
            self.bars_hidden = !self.bars_hidden;
        }
        if copy {
            if let Some(r) = &self.reader {
                let txt = r.selection_text();
                if !txt.is_empty() {
                    ctx.copy_text(txt);
                    let t = ctx.input(|i| i.time);
                    self.toast = Some(("已复制".to_string(), t));
                }
            }
        }
        // 键盘翻页也走翻页动画，和点按/拖动的手感保持一致。
        let t = ctx.input(|i| i.time);
        if next {
            self.turn_page(true, t);
        } else if prev {
            self.turn_page(false, t);
        }
    }

    fn shelf(&mut self, ui: &mut egui::Ui) {
        // 书架固定用浅色外观：阅读主题（含夜间模式）只作用于阅读区，不影响书架。
        let th = theme::SHELF;
        let bg = th.bg;
        let bgc = Color32::from_rgb(bg[0], bg[1], bg[2]);
        let acc = accent(th);
        let ctx = ui.ctx().clone();

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(bgc))
            .show(ui, |ui| {
                // 手机竖屏一排放不下「标题 + 设置 + 导入 + 排序」，窄屏把排序挪到第二排，
                // 并去掉拖拽提示（手机上没有拖文件这回事）。
                let narrow = ui.available_width() < 560.0;
                let pad = if narrow { 14.0 } else { 24.0 };
                ui.add_space(if narrow { 14.0 } else { 24.0 });
                ui.horizontal(|ui| {
                    ui.add_space(pad);
                    ui.label(
                        RichText::new("Sumire")
                            .size(if narrow { 20.0 } else { 26.0 })
                            .color(acc)
                            .strong(),
                    );
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(format!("{} 本", self.lib.entries.len()))
                            .size(12.0)
                            .weak(),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_space(pad);
                        if ui.button("设置").clicked() {
                            self.show_settings = true;
                        }
                        ui.add_space(6.0);
                        if ui
                            .button(RichText::new("＋").size(16.0).color(acc))
                            .on_hover_text("导入书籍")
                            .clicked()
                        {
                            // 没有存储权限时导什么都是空的：先把系统授权页拉起来。
                            let has = crate::platform::perm::has_storage_permission();
                            crate::debug_log(&format!("click + has_perm={has}"));
                            if !has {
                                crate::debug_log("request permission begin");
                                crate::platform::perm::request_storage_permission();
                                crate::debug_log("request permission end");
                            }
                            crate::debug_log("ImportUi::new begin");
                            self.import = Some(crate::importer::ImportUi::new());
                            crate::debug_log("ImportUi::new done");
                        }
                        if !narrow {
                            ui.add_space(6.0);
                            let mut sort = self.lib.sort;
                            egui::ComboBox::from_id_salt("shelf_sort")
                                .selected_text(sort.name())
                                .width(96.0)
                                .show_ui(ui, |ui| {
                                    for s in [
                                        SortMode::Recent,
                                        SortMode::Title,
                                        SortMode::Added,
                                        SortMode::Manual,
                                    ] {
                                        ui.selectable_value(&mut sort, s, s.name());
                                    }
                                });
                            if sort != self.lib.sort {
                                self.lib.set_sort(sort);
                            }
                            ui.label(RichText::new("排序").size(12.0).weak());
                        }
                    });
                });
                ui.add_space(6.0);
                let folders: Vec<String> = {
                    let mut v: Vec<String> = self
                        .lib
                        .entries
                        .iter()
                        .filter_map(|e| e.folder.clone())
                        .collect();
                    v.sort();
                    v.dedup();
                    v
                };
                ui.horizontal(|ui| {
                    ui.add_space(pad);
                    if ui
                        .selectable_label(!self.shelf_recent, RichText::new("全部").size(12.0))
                        .clicked()
                    {
                        self.shelf_recent = false;
                    }
                    if ui
                        .selectable_label(self.shelf_recent, RichText::new("最近阅读").size(12.0))
                        .clicked()
                    {
                        self.shelf_recent = true;
                    }
                    ui.add_space(8.0);
                    let mut pick: Option<Option<String>> = None;
                    egui::ComboBox::from_id_salt("shelf_folder")
                        .selected_text(match &self.shelf_folder {
                            Some(f) => truncate_chars(f, 16),
                            None => "全部分类".to_string(),
                        })
                        .width(if narrow { 92.0 } else { 120.0 })
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(self.shelf_folder.is_none(), "全部分类")
                                .clicked()
                            {
                                pick = Some(None);
                            }
                            for f in &folders {
                                let on = self.shelf_folder.as_deref() == Some(f.as_str());
                                if ui.selectable_label(on, f).clicked() {
                                    pick = Some(Some(f.clone()));
                                }
                            }
                        });
                    if let Some(p) = pick {
                        self.shelf_folder = p;
                        self.shelf_recent = false;
                    }
                    if narrow {
                        // 窄屏把排序挪到这一排，右对齐，刚好补上第一排省下的位置。
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add_space(pad);
                            let mut sort = self.lib.sort;
                            egui::ComboBox::from_id_salt("shelf_sort")
                                .selected_text(sort.name())
                                .width(88.0)
                                .show_ui(ui, |ui| {
                                    for s in [
                                        SortMode::Recent,
                                        SortMode::Title,
                                        SortMode::Added,
                                        SortMode::Manual,
                                    ] {
                                        ui.selectable_value(&mut sort, s, s.name());
                                    }
                                });
                            if sort != self.lib.sort {
                                self.lib.set_sort(sort);
                            }
                        });
                    } else {
                        ui.add_space(12.0);
                        ui.label(RichText::new("点 ＋ 按路径导入 EPUB").size(12.0).weak());
                    }
                });
                ui.add_space(14.0);

                if self.lib.entries.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(80.0);
                        ui.label(RichText::new("书库还是空的").size(16.0));
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(if narrow {
                                "点右上角 ＋ 按路径导入 EPUB"
                            } else {
                                "点右上角 ＋，再选一个 .epub 文件"
                            })
                            .size(12.0)
                            .weak(),
                        );
                    });
                    return;
                }

                let mut entries = self.lib.entries.clone();
                if let Some(f) = &self.shelf_folder {
                    entries.retain(|e| e.folder.as_deref() == Some(f.as_str()));
                }
                let allow_drag = !self.shelf_recent && self.shelf_folder.is_none();
                if self.shelf_recent {
                    entries.retain(|e| e.last > 0);
                    entries.sort_by_key(|e| std::cmp::Reverse(e.last));
                    if entries.is_empty() {
                        ui.horizontal(|ui| {
                            ui.add_space(pad);
                            ui.label(RichText::new("还没有阅读记录").size(12.0).weak());
                        });
                        return;
                    }
                }
                let avail = ui.available_width() - pad * 2.0;
                let gap = if narrow { 10.0 } else { 14.0 };
                // 手机上两列封面才够大（一列太浪费、三列又小得看不清字）；
                // 桌面上保持三列起步。
                let min_cols = if narrow { 2 } else { 3 };
                let cols = ((avail / 156.0).floor() as usize).clamp(min_cols, 6);
                let cell_w = ((avail - gap * (cols.saturating_sub(1) as f32)) / cols as f32)
                    .max(90.0);
                let cover_h = cell_w * 1.5;
                let mut open: Option<std::path::PathBuf> = None;
                self.shelf_rects.clear();
                let now_t = ui.input(|i| i.time);
                let ptr = ui.input(|i| i.pointer.interact_pos());
                let mut expired: Vec<String> = Vec::new();
                let mut drag_card: Option<(Option<egui::TextureHandle>, String)> = None;

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_space(2.0);
                        let mut i = 0usize;
                        while i < entries.len() {
                            ui.horizontal(|ui| {
                                ui.add_space(pad);
                                for c in 0..cols {
                                    let idx = i + c;
                                    if idx >= entries.len() {
                                        break;
                                    }
                                    let e = &entries[idx];
                                    let pct = self.progress.percent(&e.id).unwrap_or(0.0);
                                    let key = e.path.to_string_lossy().to_string();
                                    let tex = self.cover_tex(&ctx, &e.path, &key, cell_w);
                                    let slot = ui.cursor().min;
                                    let target =
                                        Rect::from_min_size(slot, vec2(cell_w, cover_h + 74.0));
                                    // 重排后的滑动动画：从旧位置补到新位置
                                    let mut off = egui::Vec2::ZERO;
                                    if let Some((from, t0)) = self.shelf_anim.get(&e.id) {
                                        let k = ((now_t - *t0) / SHELF_SLIDE_SECS) as f32;
                                        if k < 1.0 {
                                            let a = 1.0 - (1.0 - k).powi(3);
                                            off = (*from - slot) * (1.0 - a);
                                            ctx.request_repaint();
                                        } else {
                                            expired.push(e.id.clone());
                                        }
                                    }
                                    let dragging = self.shelf_drag == Some(idx);
                                    if dragging {
                                        drag_card = Some((tex.clone(), e.title.clone()));
                                    }
                                    ui.allocate_ui_with_layout(
                                        vec2(cell_w, cover_h + 74.0),
                                        Layout::top_down(Align::Min),
                                        |ui| {
                                            let resp = self.shelf_cell(
                                                ui,
                                                e,
                                                pct,
                                                tex,
                                                cell_w,
                                                cover_h,
                                                th.dark,
                                                acc,
                                                off,
                                                dragging,
                                            );
                                            self.shelf_rects.push((idx, target));
                                            if resp.clicked() && self.shelf_menu.is_none() {
                                                open = Some(e.path.clone());
                                            }
                                            // 长按不动 → 弹出操作菜单
                                            if resp.is_pointer_button_down_on()
                                                && self.shelf_menu.is_none()
                                                && self.shelf_drag.is_none()
                                            {
                                                match self.shelf_press {
                                                    None => {
                                                        self.shelf_press = Some((idx, now_t))
                                                    }
                                                    Some((pi, pt)) => {
                                                        if pi == idx
                                                            && now_t - pt >= SHELF_LONG_SECS
                                                        {
                                                            self.shelf_menu = Some((
                                                                idx,
                                                                ptr.unwrap_or(target.center()),
                                                            ));
                                                            self.shelf_press = None;
                                                        }
                                                    }
                                                }
                                                ctx.request_repaint_after(
                                                    std::time::Duration::from_millis(60),
                                                );
                                            }
                                            // 按住后拖动 → 进入排序拖动
                                            if resp.dragged() && allow_drag {
                                                if let Some((pi, pt)) = self.shelf_press {
                                                    if pi == idx && now_t - pt >= 0.35 {
                                                        self.shelf_drag = Some(idx);
                                                        ctx.request_repaint();
                                                    }
                                                }
                                            }
                                        },
                                    );
                                    if c + 1 < cols {
                                        ui.add_space(gap);
                                    }
                                }
                            });
                            ui.add_space(gap + 4.0);
                            i += cols;
                        }
                        ui.add_space(24.0);
                    });
                for id in expired {
                    self.shelf_anim.remove(&id);
                }

                if ui.input(|i| i.pointer.any_released()) {
                    if let Some(from) = self.shelf_drag.take() {
                        if let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
                            let target = self
                                .shelf_rects
                                .iter()
                                .find(|(_, r)| r.contains(p))
                                .map(|(i, _)| *i);
                            if let Some(to) = target {
                                if to != from && to < entries.len() {
                                    // 先按条目 id 记下旧位置，重排后逐格滑过去
                                    let old: std::collections::HashMap<String, egui::Pos2> = self
                                        .shelf_rects
                                        .iter()
                                        .filter_map(|(i, r)| {
                                            entries.get(*i).map(|e| (e.id.clone(), r.min))
                                        })
                                        .collect();
                                    self.lib.reorder(from, to);
                                    let t0 = ui.input(|i| i.time);
                                    self.shelf_anim.clear();
                                    for e in self.lib.entries.iter() {
                                        if let Some(m) = old.get(&e.id) {
                                            self.shelf_anim.insert(e.id.clone(), (*m, t0));
                                        }
                                    }
                                    ctx.request_repaint();
                                }
                            }
                        }
                    }
                    self.shelf_press = None;
                }

                // 拖动中的浮卡：画在所有格子之上，跟着指针走
                if let (Some(idx), Some((tex, title))) = (self.shelf_drag, drag_card) {
                    if let Some(q) = ptr {
                        let layer = egui::LayerId::new(
                            egui::Order::Tooltip,
                            egui::Id::unique("shelf_drag_card"),
                        );
                        let p = ctx.layer_painter(layer);
                        let card = Rect::from_center_size(q, vec2(cell_w, cover_h));
                        p.rect_filled(
                            card.translate(vec2(4.0, 6.0)),
                            4.0,
                            Color32::from_black_alpha(if th.dark { 90 } else { 45 }),
                        );
                        match &tex {
                            Some(t) => {
                                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                                p.image(t.id(), card, uv, Color32::WHITE);
                            }
                            None => {
                                p.rect_filled(
                                    card,
                                    4.0,
                                    if th.dark {
                                        Color32::from_rgb(0x2a, 0x2a, 0x2a)
                                    } else {
                                        Color32::from_rgb(0xe9, 0xe9, 0xe9)
                                    },
                                );
                            }
                        }
                        let tcol = if th.dark {
                            Color32::from_gray(230)
                        } else {
                            Color32::from_gray(30)
                        };
                        let tg = wrap_lines(
                            &p,
                            &title,
                            egui::FontId::proportional(13.0),
                            tcol,
                            cell_w,
                            2,
                        );
                        p.galley(card.min + vec2(0.0, cover_h + 6.0), tg, tcol);
                        p.rect_stroke(
                            card,
                            4.0,
                            egui::Stroke::new(1.5, acc),
                            egui::StrokeKind::Outside,
                        );
                        // 落点提示：指针所在的格子画个高亮框
                        if let Some((ti, r)) = self
                            .shelf_rects
                            .iter()
                            .find(|(_, r)| r.contains(q))
                            .map(|(i, r)| (*i, *r))
                        {
                            if ti != idx {
                                p.rect_stroke(
                                    Rect::from_min_size(r.min, vec2(cell_w, cover_h)),
                                    4.0,
                                    egui::Stroke::new(2.0, acc),
                                    egui::StrokeKind::Outside,
                                );
                            }
                        }
                        ctx.request_repaint();
                    }
                }

                // 长按菜单
                if let Some((idx, at)) = self.shelf_menu {
                    match entries.get(idx) {
                        None => self.shelf_menu = None,
                        Some(e) => {
                            let path = e.path.clone();
                            let mut act: Option<u8> = None;
                            let area = egui::Area::new(egui::Id::unique("shelf_menu"))
                                .order(egui::Order::Tooltip)
                                .fixed_pos(at)
                                .show(&ctx, |ui| {
                                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                                        ui.set_min_width(132.0);
                                        if ui.button("显示详情").clicked() {
                                            act = Some(0);
                                        }
                                        if ui.button("更换封面").clicked() {
                                            act = Some(1);
                                        }
                                        if ui.button("文件路径").clicked() {
                                            act = Some(2);
                                        }
                                        ui.separator();
                                        if ui.button("从书架删除").clicked() {
                                            act = Some(3);
                                        }
                                    });
                                });
                            let menu_rect = area.response.rect;
                            // 点到菜单外面就收起来（这一下不再触发打开书籍）
                            if act.is_none() && ctx.input(|i| i.pointer.any_click()) {
                                let inside = ptr.map(|q| menu_rect.contains(q)).unwrap_or(false);
                                if !inside {
                                    self.shelf_menu = None;
                                }
                            }
                            match act {
                                Some(0) => {
                                    self.shelf_info = Some(path);
                                    self.shelf_menu = None;
                                }
                                Some(1) => {
                                    self.cover_target = Some(path);
                                    self.toast =
                                        Some(("把图片拖进窗口即可更换封面".to_string(), now_t));
                                    self.shelf_menu = None;
                                }
                                Some(2) => {
                                    ctx.copy_text(path.to_string_lossy().to_string());
                                    self.toast = Some(("路径已复制到剪贴板".to_string(), now_t));
                                    self.shelf_menu = None;
                                }
                                Some(3) => {
                                    // 删除会动用户的原始文件，先弹确认框让用户选「删不删文件」。
                                    self.shelf_del = Some(path);
                                    self.shelf_del_file = false;
                                    self.shelf_menu = None;
                                }
                                _ => {}
                            }
                        }
                    }
                }

                if let Some(p) = open {
                    self.open_path(&p);
                }
            });

        // 等待拖入封面图时的提示条
        if self.cover_target.is_some() {
            let r = ctx.content_rect();
            let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("cover_hint"));
            let p = ctx.layer_painter(layer);
            let band = Rect::from_center_size(
                pos2(r.center().x, r.top() + 46.0),
                vec2(320.0, 40.0),
            );
            p.rect_filled(band, 8.0, acc);
            p.text(
                band.center(),
                egui::Align2::CENTER_CENTER,
                "把图片拖进窗口即可更换封面",
                egui::FontId::proportional(14.0),
                Color32::WHITE,
            );
            ctx.request_repaint();
        }

        if let Some(p) = self.shelf_info.clone() {
            self.shelf_info_window(&ctx, &p, th);
        }
        self.toast_draw(&ctx, th, ctx.content_rect());
    }

    /// 书籍详情弹窗：封面、书名、作者、章节数、文件信息与路径。
    fn shelf_info_window(&mut self, ctx: &egui::Context, path: &std::path::Path, th: theme::Theme) {
        let entry = self.lib.entries.iter().find(|e| e.path == path).cloned();
        let e = match entry {
            Some(e) => e,
            None => {
                self.shelf_info = None;
                return;
            }
        };
        let key = format!("info:{}", e.path.to_string_lossy());
        let tex = self.cover_tex(ctx, &e.path, &key, 108.0);
        let size = std::fs::metadata(&e.path).map(|m| m.len()).unwrap_or(0);
        let mut close = false;
        egui::Window::new("书籍详情")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    match tex {
                        Some(t) => {
                            ui.image((t.id(), vec2(108.0, 162.0)));
                        }
                        None => {
                            let (r, _) =
                                ui.allocate_exact_size(vec2(108.0, 162.0), Sense::hover());
                            ui.painter().rect_filled(
                                r,
                                4.0,
                                if th.dark {
                                    Color32::from_rgb(0x2a, 0x2a, 0x2a)
                                } else {
                                    Color32::from_rgb(0xe9, 0xe9, 0xe9)
                                },
                            );
                        }
                    }
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.set_max_width(300.0);
                        ui.label(RichText::new(&e.title).size(15.0).strong());
                        ui.add_space(4.0);
                        if !e.creator.is_empty() {
                            ui.label(RichText::new(&e.creator).size(12.0).weak());
                        }
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(format!("{} 章", e.chapters))
                                .size(12.0)
                                .weak(),
                        );
                        ui.label(
                            RichText::new(format!("{:.1} MB", size as f64 / 1_048_576.0))
                                .size(12.0)
                                .weak(),
                        );
                        if e.added > 0 {
                            ui.label(
                                RichText::new(format!("添加于 {}", date_text(e.added)))
                                    .size(12.0)
                                    .weak(),
                            );
                        }
                        ui.add_space(6.0);
                        ui.label(RichText::new("文件路径").size(11.0).weak());
                        let p = e.path.to_string_lossy().to_string();
                        ui.add(
                            egui::Label::new(RichText::new(&p).size(11.0))
                                .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                        if ui.button("复制路径").clicked() {
                            ctx.copy_text(p);
                            self.toast = Some(("路径已复制".to_string(), ctx.input(|i| i.time)));
                        }
                    });
                });
                ui.add_space(6.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("关闭").clicked() {
                        close = true;
                    }
                });
            });
        if close {
            self.shelf_info = None;
        }
    }

    /// 删除确认框：从书架移除前问一句「要不要连磁盘上的文件一起删」。
    /// 导入不再拷贝之后，磁盘上那个文件就是用户自己的书，默认不动它。
    fn delete_window(&mut self, ctx: &egui::Context) {
        let path = match self.shelf_del.clone() {
            Some(p) => p,
            None => return,
        };
        let title = self
            .lib
            .entries
            .iter()
            .find(|e| e.path == path)
            .map(|e| e.title.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| {
                path.file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default()
            });
        let mut confirm = false;
        let mut cancel = false;
        let mut open = true;
        egui::Window::new("从书架移除")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_min_width(320.0);
                ui.label(RichText::new(&title).size(14.5).strong());
                ui.add_space(4.0);
                let p = path.to_string_lossy().to_string();
                ui.add(
                    egui::Label::new(RichText::new(&p).size(11.0).weak())
                        .wrap_mode(egui::TextWrapMode::Wrap),
                );
                ui.add_space(10.0);
                ui.checkbox(
                    &mut self.shelf_del_file,
                    RichText::new("同时删除磁盘上的这个文件").size(13.5),
                );
                ui.label(
                    RichText::new("不勾选则只从书架移除，原始文件保持不动。")
                        .size(11.0)
                        .weak(),
                );
                ui.add_space(8.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("移除").clicked() {
                        confirm = true;
                    }
                    if ui.button("取消").clicked() {
                        cancel = true;
                    }
                });
            });
        if confirm {
            let err = self.lib.remove(&path, self.shelf_del_file);
            self.covers.clear();
            let msg = match err {
                Some(e) => e,
                None => "已从书架移除".to_string(),
            };
            self.toast = Some((msg, ctx.input(|i| i.time)));
            self.shelf_del = None;
            self.shelf_del_file = false;
            self.redraw();
        } else if cancel || !open {
            self.shelf_del = None;
            self.shelf_del_file = false;
        }
    }

    /// 导入界面：左栏智能扫描候选书（可多选），右栏目录浏览（可勾散书或整夹分组导入）。
    /// 宽屏两栏并排，手机竖屏退化成标签页。
    fn import_window(&mut self, ctx: &egui::Context) {
        if self.import.is_none() {
            return;
        }
        let now = ctx.input(|i| i.time);
        // 手机竖屏只有 400 上下逻辑点，两栏各摊 200 点谁都不好用：
        // 宽度不够就退化成「标签页 + 单栏」，一屏只放一栏。
        let screen = ctx.content_rect().size();
        let two_col = screen.x >= 620.0;
        // 真机竖屏逻辑宽度常见只有 320~400 点：上下限按屏幕现算，别让窗口比屏幕还宽。
        let w = (screen.x - 16.0).clamp(220.0, 820.0);
        let h = (screen.y - 16.0).clamp(180.0, 560.0);
        {
            static FIRST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
            if FIRST.swap(false, std::sync::atomic::Ordering::Relaxed) {
                crate::debug_log(&format!(
                    "import_window first draw screen={}x{} two_col={two_col}",
                    screen.x, screen.y
                ));
            }
        }
        let mut open = true;
        let mut busy = false;
        let mut want_pick = false;
        // 在导入界面里点某一本书：直接打开它（顺手关掉导入弹窗），不用先导入再回书架找。
        let mut open_book: Option<std::path::PathBuf> = None;
        if let Some(imp) = self.import.as_mut() {
            egui::Window::new("导入书籍")
                .order(egui::Order::Foreground)
                .open(&mut open)
                .collapsible(false)
                .resizable(true)
                .constrain_to(ctx.content_rect())
                .default_size(vec2(w, h))
                .show(ctx, |ui| {
                    if imp.importing {
                        let frac = if imp.total > 0 {
                            imp.done as f32 / imp.total as f32
                        } else {
                            0.0
                        };
                        let text = if imp.total > 0 {
                            format!("{}/{}  {}", imp.done, imp.total, imp.current)
                        } else {
                            "正在统计文件…".to_string()
                        };
                        ui.add(egui::ProgressBar::new(frac).text(text));
                    } else if let Some((msg, until)) = &imp.note {
                        if now < *until {
                            ui.label(RichText::new(msg).size(13.0).strong());
                        }
                    }
                    if two_col {
                        ui.columns(2, |cols| {
                            import_left(&mut cols[0], imp, &mut want_pick, &mut open_book);
                            import_right(&mut cols[1], imp, &mut open_book);
                        });
                    } else {
                        ui.horizontal(|ui| {
                            if ui
                                .selectable_label(imp.tab == 0, RichText::new("智能导入").size(13.0))
                                .clicked()
                            {
                                imp.tab = 0;
                            }
                            if ui
                                .selectable_label(imp.tab == 1, RichText::new("目录浏览").size(13.0))
                                .clicked()
                            {
                                imp.tab = 1;
                            }
                        });
                        ui.separator();
                        if imp.tab == 0 {
                            import_left(ui, imp, &mut want_pick, &mut open_book);
                        } else {
                            import_right(ui, imp, &mut open_book);
                        }
                    }
                });
            {
                static DREW: std::sync::atomic::AtomicBool =
                    std::sync::atomic::AtomicBool::new(false);
                if !DREW.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    crate::debug_log("import_window first frame drawn");
                }
            }
            busy = imp.scanning || imp.importing;
        }
        // PC：系统文件对话框是阻塞调用，只在点了按钮的那一帧里跑。
        // 支持多选，选完按「归入同一个分类」的勾选状态一起导入。
        #[cfg(not(target_os = "android"))]
        if want_pick {
            if let Some(files) = pick_epubs() {
                if let Some(imp) = self.import.as_mut() {
                    imp.start_import_files(files);
                }
            }
        }
        if !open {
            self.import = None;
        }
        // 点书直接打开：关掉导入弹窗，进入阅读页（open_path 会自己把书登记进书库）。
        if let Some(p) = open_book {
            self.import = None;
            self.open_path(&p);
            self.redraw();
            return;
        }
        // 扫描 / 导入都在后台线程推进，界面靠这一句轮询消息。
        if busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    fn shelf_cell(
        &self,
        ui: &mut egui::Ui,
        e: &crate::library::Entry,
        pct: f32,
        tex: Option<egui::TextureHandle>,
        cell_w: f32,
        cover_h: f32,
        dark: bool,
        acc: Color32,
        off: egui::Vec2,
        ghost: bool,
    ) -> egui::Response {
        let sense = Sense::click_and_drag();
        let (rect, resp) = ui.allocate_exact_size(vec2(cell_w, cover_h + 74.0), sense);
        let p = ui.painter();
        let rect = rect.translate(off);
        let card = Rect::from_min_size(rect.min, vec2(cell_w, cover_h));
        if ghost {
            // 拖动时原位只留一个虚影框，真正的卡片由浮层跟着指针走
            p.rect_stroke(
                card,
                4.0,
                egui::Stroke::new(
                    1.0,
                    if dark {
                        Color32::from_gray(80)
                    } else {
                        Color32::from_gray(200)
                    },
                ),
                egui::StrokeKind::Inside,
            );
            return resp;
        }
        p.rect_filled(
            card,
            4.0,
            if dark {
                Color32::from_rgb(0x2a, 0x2a, 0x2a)
            } else {
                Color32::from_rgb(0xe9, 0xe9, 0xe9)
            },
        );
        match tex {
            Some(t) => {
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                p.image(t.id(), card, uv, Color32::WHITE);
            }
            None => {
                p.text(
                    card.center(),
                    egui::Align2::CENTER_CENTER,
                    "无封面",
                    egui::FontId::proportional(12.0),
                    if dark {
                        Color32::from_gray(120)
                    } else {
                        Color32::from_gray(150)
                    }
                );
            }
        }
        let title_col = if dark {
            Color32::from_gray(230)
        } else {
            Color32::from_gray(30)
        };
        let tp = rect.min + vec2(0.0, cover_h + 6.0);
        // 标题最多两行，超出用省略号裁掉
        let tg = wrap_lines(
            p,
            &e.title,
            egui::FontId::proportional(13.0),
            title_col,
            cell_w,
            2,
        );
        p.galley(tp, tg, title_col);
        let ap = tp + vec2(0.0, 38.0);
        p.text(
            ap,
            egui::Align2::LEFT_TOP,
            truncate_chars(&e.creator, 20),
            egui::FontId::proportional(11.0),
            if dark {
                Color32::from_gray(150)
            } else {
                Color32::from_gray(110)
            },
        );
        let bar = Rect::from_min_size(ap + vec2(0.0, 18.0), vec2(cell_w, 4.0));
        p.rect_filled(
            bar,
            2.0,
            if dark {
                Color32::from_gray(70)
            } else {
                Color32::from_gray(210)
            },
        );
        let mut fill = bar;
        fill.set_width((cell_w * pct.clamp(0.0, 1.0)).max(0.0));
        if pct > 0.001 {
            p.rect_filled(fill, 2.0, acc);
        }
        p.text(
            bar.left_bottom() + vec2(0.0, 3.0),
            egui::Align2::LEFT_TOP,
            format!("{:.0}%", pct * 100.0),
            egui::FontId::proportional(10.0),
            if dark {
                Color32::from_gray(140)
            } else {
                Color32::from_gray(120)
            },
        );
        if resp.hovered() && self.shelf_drag.is_none() {
            p.rect_stroke(
                rect,
                4.0,
                egui::Stroke::new(1.0, acc.gamma_multiply(0.7)),
                egui::StrokeKind::Outside,
            );
        }
        resp
    }

    fn cover_tex(
        &mut self,
        ctx: &egui::Context,
        path: &std::path::Path,
        key: &str,
        want: f32,
    ) -> Option<egui::TextureHandle> {
        // 纹理按实际显示像素来：格子多大就解多大。母版是 512x768，直接整张传上屏
        // 缩到 160 点既是 3 倍下采样（边缘锯齿），又多占一倍多的显存。
        let px = ((want * ctx.pixels_per_point()).round() as u32).clamp(96, 1024);
        // 对齐到 64 的整数倍：窗口小幅拖动时不必为几个像素的差重传纹理。
        let bucket = px.div_ceil(64) * 64;
        if let Some((b, tex)) = self.covers.get(key) {
            if *b == bucket {
                return tex.clone();
            }
        }
        // 用户自定义封面优先于 EPUB 内嵌封面
        let bytes = std::fs::read(crate::library::cover_file(path))
            .ok()
            .or_else(|| {
                crate::epub::Book::open(path)
                    .ok()
                    .and_then(|b| b.cover_bytes())
            });
        let h = bucket * 3 / 2;
        let tex = bytes
            .and_then(|bytes| crate::importer::decode_cover(&bytes, bucket, h))
            .map(|(data, w, h)| {
                let img =
                    egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &data);
                // 纹理已经贴着显示尺寸，留 mipmap 只是为了窗口拉伸时缩小不抖。
                ctx.load_texture(
                    format!("cover:{key}"),
                    img,
                    egui::TextureOptions::LINEAR
                        .with_mipmap_mode(Some(egui::TextureFilter::Linear)),
                )
            });
        self.covers.insert(key.to_string(), (bucket, tex.clone()));
        tex
    }

    fn reader_ui(&mut self, ui: &mut egui::Ui) {
        let trace = std::env::var_os("SUMIRE_TRACE").is_some();
        let t_all = std::time::Instant::now();
        let ctx = ui.ctx().clone();
        let th = self.th();
        let bg = th.bg;
        let bgc = Color32::from_rgb(bg[0], bg[1], bg[2]);

        let mut t_canvas = std::time::Duration::ZERO;
        let mut t_input = std::time::Duration::ZERO;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(bgc))
            .show(ui, |ui| {
                let avail = ui.available_size();
                let (rect, resp) =
                    ui.allocate_exact_size(avail, Sense::click_and_drag());
                let t0 = std::time::Instant::now();
                self.canvas_paint(ui, rect);
                t_canvas = t0.elapsed();
                let t0 = std::time::Instant::now();
                self.canvas_input(ui, &resp, rect);
                t_input = t0.elapsed();
            });

        self.page_overlay(&ctx, th);
        self.selection_overlay(&ctx, th);
        self.toc_drawer(&ctx, th);
        // 图片查看铺满整屏，必须画在工具栏之下：工具栏（Foreground 且更晚创建）
        // 会盖在图片之上，按钮点击也优先落到工具栏，动作不受影响。
        self.zoom_overlay(&ctx);
        self.reader_bars(&ctx, th);
        self.mark_toast(&ctx, th);
        self.copy_toast(&ctx, th);

        self.search_window(&ctx);
        if trace {
            let total = t_all.elapsed();
            if total.as_millis() >= 15 {
                eprintln!(
                    "reader_ui: canvas={:.1}ms input={:.1}ms rest={:.1}ms total={:.1}ms",
                    t_canvas.as_secs_f64() * 1000.0,
                    t_input.as_secs_f64() * 1000.0,
                    (total - t_canvas - t_input).as_secs_f64() * 1000.0,
                    total.as_secs_f64() * 1000.0
                );
            }
        }
    }

    /// 页眉页脚（仿 iReader）：左上章节标题，左下页码，右下时间 | 电量。
    fn page_overlay(&mut self, ctx: &egui::Context, th: theme::Theme) {
        let base = match self.canvas_rect {
            Some(r) => r,
            None => return,
        };
        // 页眉页脚用正文字色；夜间主题的字色本来就贴近纸色（#333 on #000），
        // 照搬会看不见，这时换成浅色。有底图的主题按浅底处理，保留原字色。
        // 菜单展开时页脚压在深灰菜单条（#2C2C2C）上，日间主题的深色字会直接糊掉，
        // 这时固定用白色，和菜单里的文字同色；页眉在纸面上，始终用正文字色。
        let ink = if th.bg_img.is_some() {
            Color32::from_rgb(th.fg[0], th.fg[1], th.fg[2])
        } else {
            ink_on(
                Color32::from_rgb(th.bg[0], th.bg[1], th.bg[2]),
                Color32::from_rgb(th.fg[0], th.fg[1], th.fg[2]),
            )
        };
        let color = if !self.bars_hidden {
            Color32::from_rgb(0xFF, 0xFF, 0xFF)
        } else {
            ink
        };
        let (title, pages, pending) = match &mut self.reader {
            Some(r) => {
                let t = r.chapter_title().to_string();
                let t = if t.is_empty() {
                    r.book.title.clone()
                } else {
                    t
                };
                let (cur, total) = r.book_page();
                (t, page_label(cur, total), r.pages_pending())
            }
            None => return,
        };
        if pending {
            ctx.request_repaint();
        }
        // 翻页时邻页已经滑进来，它的页眉页脚要提前算好（邻章标题来自目录、
        // 页码来自页数统计），跨章翻页时就不会先顶着上一章的标题、落位后才跳变。
        // 但页眉页脚本身固定在原位不动：它们不属于纸面，跟着纸面平移会看起来
        // 像整块屏幕在晃，拖动翻页时尤其明显。跨页只做交叉淡化：
        // 页码按翻页进度淡入淡出，章节名只在真正跨章时才切换。
        // 书签角标同样预载：当前页与邻页各判一次，只在真正有书签的那一页出现。
        let marks = self.marks.list(&self.cur_key).to_vec();
        let marked_cur = match &self.reader {
            Some(r) => r.page_marked(&marks),
            None => false,
        };
        let w_pt = base.width().max(1.0);
        // 每条 lane 依次是：横向偏移、章节名、章节名透明度、页码、页码透明度、书签。
        // 横向偏移恒为 0（页眉页脚固定不动），保留字段只为绘制端统一处理。
        let mut lanes: Vec<(f32, String, f32, String, f32, bool)> = Vec::new();
        // 页码与章节名不做交叉淡化：两条 lane 画在同一位置，半透明叠加会让两段
        // 不同的文字糊成一团（跨章切标题时最明显），看起来就是在抖。
        // 越过翻页判定阈值就直接整块换成邻页的字，之后落位也不会再跳一次。
        let mut shown: Option<(String, String, bool)> = None;
        if let Some(f) = &self.flip {
            let prog = ((-(f.dir as f32) * f.dx) / w_pt).clamp(0.0, 1.0);
            if prog >= FLIP_COMMIT {
                let (t, cur, total) = match &mut self.reader {
                    Some(r) => r.neighbor_labels(f.dir as i32),
                    None => (String::new(), None, None),
                };
                let marked_nb = match &self.reader {
                    Some(r) => r.neighbor_marked(f.dir as i32, &marks),
                    None => false,
                };
                // 邻页同一章时沿用当前章名，避免标题闪一下又变回来。
                let tt = if t.is_empty() || t == title {
                    title.clone()
                } else {
                    t
                };
                shown = Some((tt, page_label(cur, total), marked_nb));
            }
        }
        match shown {
            Some((t, pg, mk)) => lanes.push((0.0, t, 1.0, pg, 1.0, mk)),
            None => lanes.push((0.0, title, 1.0, pages, 1.0, marked_cur)),
        }
        let clock = clock_text();
        // 页脚时间 / 电量是状态信息：静态阅读时 egui 不会自己出帧，这里每 10 秒
        // 约一帧唤醒（与状态缓存同周期），分钟跳变和电量变化才会跟着刷新。
        ctx.request_repaint_after(std::time::Duration::from_secs(10));
        let foot = match battery_text() {
            Some(b) => format!("{clock} | {b}"),
            None => clock,
        };
        let layer =
            egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("page_overlay"));
        let p = ctx.layer_painter(layer);
        // 书签画在 Middle：工具栏展开时压在上面，角标本身不跟着菜单移动。
        let mark_layer =
            egui::LayerId::new(egui::Order::Middle, egui::Id::unique("page_mark"));
        let pm = ctx.layer_painter(mark_layer);
        let font = egui::FontId::proportional(11.0);
        // 章节名和正文同一款字（常规字重），只把字号放大一点，贴着页面顶边 2px。
        let head_font = egui::FontId::proportional(13.0);
        // 页眉页脚用固定的贴边距离，不跟正文的左右边距联动：
        // 调排版边距只该影响正文，章节名 / 页码 / 时间电量的位置不能跟着跑。
        let pad_x = reader::HEAD_PAD;
        let left = base.left() + pad_x;
        let right = base.right() - pad_x;
        // 上下边距被压进文字带时，页眉页脚跟着淡出：带里已经没有它们的位置，
        // 硬画会直接压在正文上（边距越小越淡，留 6px 过渡）。
        // 工具栏展开时页脚落在深色菜单条上，不占正文，不做淡出。
        let band_k = if self.bars_hidden {
            let py = self.reader.as_ref().map(|r| r.pad_y()).unwrap_or(24.0);
            ((py - 18.0) / 6.0).clamp(0.0, 1.0)
        } else {
            1.0
        };
        // 顶栏标题只在沉浸模式（工具栏隐藏）时画；平时标题由工具栏承载，避免与工具栏重叠。
        let max_chars = ((base.width() - 2.0 * pad_x) / 13.0) as usize;
        for (off, t, ta, pg, pa, mk) in lanes.iter() {
            let ka = ta.clamp(0.0, 1.0);
            let kp = pa.clamp(0.0, 1.0);
            if ka <= 0.01 && kp <= 0.01 {
                continue;
            }
            // 角标不做透明度过渡：仿真样式两页同位，只在完全落位的那一页画。
            if *mk && kp >= 0.99 {
                let x1 = right + *off;
                let x0 = x1 - 13.0;
                let y0 = base.top();
                let y1 = y0 + 24.0;
                let mx = (x0 + x1) * 0.5;
                let red = Color32::from_rgb(214, 48, 49);
                let mut m = egui::Mesh::default();
                m.colored_vertex(pos2(x0, y0), red);
                m.colored_vertex(pos2(x1, y0), red);
                m.colored_vertex(pos2(x1, y1), red);
                m.colored_vertex(pos2(mx, y1 - 7.0), red);
                m.colored_vertex(pos2(x0, y1), red);
                m.add_triangle(0, 1, 2);
                m.add_triangle(0, 2, 3);
                m.add_triangle(0, 3, 4);
                pm.add(egui::Shape::mesh(m));
            }
            let fade = |k: f32| -> Color32 {
                if k >= 0.99 {
                    color
                } else {
                    Color32::from_rgba_unmultiplied(
                        color.r(),
                        color.g(),
                        color.b(),
                        (color.a() as f32 * k) as u8,
                    )
                }
            };
            if self.bars_hidden && ka > 0.01 && band_k > 0.01 {
                p.text(
                    pos2(left + off, base.top() + 2.0),
                    egui::Align2::LEFT_TOP,
                    truncate_chars(t, max_chars.max(6)),
                    head_font.clone(),
                    fade(ka * band_k),
                );
            }
            if kp > 0.01 && band_k > 0.01 {
                p.text(
                    pos2(left + off, base.bottom() - 6.0),
                    egui::Align2::LEFT_BOTTOM,
                    pg,
                    font.clone(),
                    fade(kp * band_k),
                );
            }
        }
        // 时间 / 电量是状态信息，不随页面滑动：只画一次，钉在右角。
        let foot_off = lanes.last().map(|l| l.0).unwrap_or(0.0);
        p.text(
            pos2(right + foot_off, base.bottom() - 6.0),
            egui::Align2::RIGHT_BOTTOM,
            &foot,
            font.clone(),
            fade(color, band_k),
        );
    }

    /// 阅读页中央呼出面板（仿 iReader 6.8）：顶栏（返回 + 书名 + 搜索）、
    /// 底部进度条与四图标工具栏、上滑展开的三页分页设置面板与底部页标签。
    fn reader_bars(&mut self, ctx: &egui::Context, th: theme::Theme) {
        let base = match self.canvas_rect {
            Some(r) => r,
            None => return,
        };
        let t = ctx.animate_bool(egui::Id::unique("bars_anim"), !self.bars_hidden);
        // 工具栏收起时顺带收起设置面板，避免下次呼出时停在半开状态。
        if self.bars_hidden {
            self.show_panel = false;
            self.panel_off = 0.0;
            self.panel_anim = None;
            self.seek_drag = None;
            self.seek_from = None;
        }
        // 设置面板高度用动画展开 / 收起，避免整条菜单瞬间跳高跳矮。
        let panel_t = ctx.animate_bool_with_time(
            egui::Id::unique("panel_open"),
            self.show_panel,
            PANEL_SECS,
        );
        if t <= 0.0 {
            return;
        }
        let (percent, pending) = match &mut self.reader {
            Some(r) => {
                let percent = r.book_percent();
                let pending = r.pages_pending();
                (percent, pending)
            }
            None => return,
        };
        if pending {
            ctx.request_repaint();
        }
        let a = (t * 255.0) as u8;
        // iReader 的菜单底色是中性深灰（#2C2C2C），不是纯黑，正文透出来也不发灰。
        let bar = Color32::from_rgba_unmultiplied(44, 44, 44, a);
        let c = BarCols {
            fg: Color32::from_rgba_unmultiplied(255, 255, 255, a),
            // 次级文字（图标下的标签、滑条数值）用 88% 白：再低在 #2C2C2C 上就发灰，
            // 日间主题下看着像「没点亮」，用户会以为字色没生效。
            dim: Color32::from_rgba_unmultiplied(255, 255, 255, (a as f32 * 0.88) as u8),
            faint: Color32::from_rgba_unmultiplied(255, 255, 255, (a as f32 * 0.30) as u8),
            hover: Color32::from_rgba_unmultiplied(255, 255, 255, (a as f32 * 0.10) as u8),
            accent: Color32::from_rgba_unmultiplied(214, 132, 66, a),
            sel: accent(th),
        };
        let BarCols {
            fg,
            dim,
            faint,
            hover,
            accent,
            ..
        } = c;
        let top_h = 56.0;
        let row_prog = 64.0;
        let row_tool = 76.0;
        // 设置面板拆成三页（亮度主题 / 字号排版 / 翻页操作），每页行数都压到 3~4 行，
        // 行距放宽到 52px：控件稀了，翻页起手蹭到滑条的机会就小。
        // 面板内容 240px、底部分页标签 52px：控件按 UI 放大到 130% 后的观感做，
        // 默认 100% 下也撑得起整块面板，不至于像一排小字挤在屏幕底部。
        let panel_content = 240.0;
        let tabs_h = 52.0;
        let panel_h = panel_content + tabs_h;
        // 面板展开时进度条行（章节条）与工具栏行（目录/夜间/设置）一起让位收起：
        // 两行都收成 0，面板直接落到屏幕底边，菜单只剩「面板」一层。
        // 只收进度条行的话，面板下面还压着一整行图标，菜单仍会顶到半屏以上。
        let prog_h = row_prog * (1.0 - panel_t);
        let tool_h = row_tool * (1.0 - panel_t);
        let total_h = tool_h + prog_h + panel_h * panel_t;
        let base_h = row_prog + row_tool;
        let pinned = self.settings.top;
        let night_mode = self.settings.night_mode;
        let mut act: Option<BarAct> = None;

        // 面板切页的位移补完统一在绘制之前推进：动画结束的这一帧就切到目标页，
        // 否则最后一帧还会画旧页，看起来像闪一下。
        if let Some((from, to, t0, dest)) = self.panel_anim {
            let k = ((ctx.input(|i| i.time) - t0) / PANEL_SECS as f64) as f32;
            if k >= 1.0 {
                self.panel_anim = None;
                self.panel_off = 0.0;
                let dest = dest.min(PANEL_PAGES - 1);
                if dest != self.panel_page {
                    self.panel_page = dest;
                    // 切页落定记一页：下次呼出面板还落在这儿。
                    if self.settings.panel_page != self.panel_page as u8 {
                        self.settings.panel_page = self.panel_page as u8;
                        self.settings.save();
                    }
                }
            } else {
                let e = 1.0 - (1.0 - k).powi(3);
                self.panel_off = from + (to - from) * e;
                ctx.request_repaint();
            }
        }

        // 切页动画推进完再取当前页，保证这一帧画的就是动画终点那一页。
        let page = self.panel_page.min(PANEL_PAGES - 1);

        // 菜单弹出时覆盖阅读区：点击收起菜单；在正文区域横向拖动仍然可以翻页。
        // 这里只铺一层透明的点击拦截区，绝不压暗正文——菜单不该改变阅读区的颜色。
        let mut mask_close = false;
        let mut mask_swipe: Option<bool> = None;
        if t > 0.001 {
            // 遮罩必须压在工具栏下面（Middle < Foreground），否则它会把菜单点击全吞掉；
            // 点击判定也只取两条工具栏之间的正文区域，绝不覆盖工具栏本身。
            let click_area = Rect::from_min_max(
                pos2(base.left(), base.top() + top_h),
                pos2(base.right(), base.bottom() - total_h),
            );
            egui::Area::new(egui::Id::unique("panel_mask"))
                .order(egui::Order::Middle)
                .fixed_pos(base.min)
                .show(ctx, |ui| {
                    ui.allocate_exact_size(base.size(), Sense::hover());
                    let resp = ui.interact(
                        click_area,
                        ui.scope_id().with("panel_mask_click"),
                        Sense::click_and_drag(),
                    );
                    // 横向拖动越过起手阈值就收起菜单并翻页：菜单开着时正文不该变成
                    // 「只能点不能拖」，左右滑动翻页是阅读页最基础的手势。
                    if resp.dragged() {
                        if let (Some(o), Some(p)) =
                            (ui.input(|i| i.pointer.press_origin()), resp.interact_pointer_pos())
                        {
                            let (dx, dy) = (p.x - o.x, p.y - o.y);
                            if dx.abs() > FLIP_SLOP && dx.abs() > dy.abs() * AXIS_RATIO {
                                mask_swipe = Some(dx < 0.0);
                            }
                        }
                    }
                    if resp.clicked() {
                        mask_close = true;
                    }
                });
        }

        // 拖动进度条时的浮窗要露出到菜单上方（菜单 Area 会把超出部分裁掉），
        // 先把内容攒在这里，等菜单画完再用顶层画笔单独画。
        let mut seek_pop: Option<(String, String, f32, Rect, bool)> = None;
        // 顶栏章节名：参考 6.8 的样式，粗体居中，和页眉取同一个章节标题。
        let head = match &self.reader {
            Some(r) => {
                let t = r.chapter_title().to_string();
                if t.is_empty() {
                    r.book.title.clone()
                } else {
                    t
                }
            }
            None => String::new(),
        };
        // 顶部栏：返回书架 + 章节名 + 置顶 + 搜索（置顶紧贴搜索左侧）。
        let y_top = base.top() - (1.0 - t) * top_h;
        egui::Area::new(egui::Id::unique("reader_top_bar"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(base.left(), y_top))
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(base.width(), top_h), Sense::hover());
                let p = ui.painter().clone();
                p.rect_filled(rect, 0.0, bar);
                let back = Rect::from_min_size(rect.min, vec2(50.0, top_h));
                let br = ui.interact(back, ui.scope_id().with("bar_back"), Sense::click());
                if br.hovered() {
                    p.rect_filled(back, 0.0, hover);
                }
                let bc = back.center();
                let st = egui::Stroke::new(1.9, fg);
                p.line_segment([pos2(bc.x + 5.5, bc.y - 7.5), pos2(bc.x - 2.0, bc.y)], st);
                p.line_segment([pos2(bc.x - 2.0, bc.y), pos2(bc.x + 5.5, bc.y + 7.5)], st);
                if br.clicked() {
                    act = Some(BarAct::Back);
                }
                // 章节名居中；左右各让出 50px 图标区，长了就截断。
                // 顶栏横向空间宽裕，标题给 17px：顶栏加高后 15px 撑不住居中位置。
                let room = (rect.width() - 100.0).max(40.0);
                let title_px = 17.0;
                let max_chars = (room / title_px) as usize;
                p.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    truncate_chars(&head, max_chars.max(6)),
                    egui::FontId::proportional(title_px),
                    fg,
                );
                let search = Rect::from_min_size(
                    pos2(rect.right() - 50.0, rect.top()),
                    vec2(50.0, top_h),
                );
                let pin_r = Rect::from_min_size(
                    pos2(rect.right() - 100.0, rect.top()),
                    vec2(50.0, top_h),
                );
                let sr = ui.interact(search, ui.scope_id().with("bar_search"), Sense::click());
                if sr.hovered() {
                    p.rect_filled(search, 0.0, hover);
                }
                bar_icon(&p, 2, search.center(), fg);
                if sr.clicked() {
                    act = Some(BarAct::Search);
                }
                let pr = ui.interact(pin_r, ui.scope_id().with("bar_pin"), Sense::click());
                if pr.hovered() {
                    p.rect_filled(pin_r, 0.0, hover);
                }
                bar_icon(&p, 3, pin_r.center(), if pinned { accent } else { fg });
                if pr.clicked() {
                    act = Some(BarAct::Pin);
                }
            });

        // 底部：设置面板（直接切页）+ 进度条行 + 工具栏图标行。
        let y_bot = base.bottom() - total_h + (1.0 - t) * base_h;
        egui::Area::new(egui::Id::unique("reader_bottom_bar"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(base.left(), y_bot))
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(base.width(), total_h), Sense::hover());
                let p = ui.painter().clone();
                p.rect_filled(rect, 0.0, bar);
                let prog_top = rect.top() + panel_h * panel_t;
                // —— 设置面板：两页横向跟手切换（也能点圆点翻页） ——
                if panel_t > 0.001 {
                    let top = rect.top();
                    let clip = Rect::from_min_max(
                        rect.min,
                        pos2(rect.right(), rect.top() + panel_h * panel_t),
                    );
                    let cp = p.with_clip_rect(clip.intersect(rect));
                    // 拖动判定先注册：后注册的滑条 / 色卡 / 分段控件会优先接住按压，
                    // 只有从空白处起手横向拖动才会切页。
                    let drag_area = Rect::from_min_max(
                        pos2(rect.left(), top),
                        pos2(rect.right(), top + panel_content),
                    );
                    let dr = ui.interact(
                        drag_area,
                        ui.scope_id().with("panel_drag"),
                        Sense::click_and_drag(),
                    );
                    // 位移保存在 App 里而不是每帧局部变量：指针停顿的那几帧不会归零回弹。
                    if dr.dragged() {
                        let dx = ui.input(|i| i.pointer.delta()).x;
                        let cur = self.panel_off;
                        // 首页只能往左拖，末页只能往右拖，中间页两个方向都能拖。
                        self.panel_off = if page == 0 {
                            (cur + dx).clamp(-rect.width(), 0.0)
                        } else if page + 1 >= PANEL_PAGES {
                            (cur + dx).clamp(0.0, rect.width())
                        } else {
                            (cur + dx).clamp(-rect.width(), rect.width())
                        };
                        self.panel_anim = None;
                        ctx.request_repaint();
                    } else if dr.drag_stopped() {
                        // 松手不立刻跳页，而是补完剩下的一段位移，切页才顺。
                        let d = self.panel_off;
                        let thr = (rect.width() * 0.12).min(90.0);
                        let to = if d <= -thr && page + 1 < PANEL_PAGES {
                            -rect.width()
                        } else if d >= thr && page > 0 {
                            rect.width()
                        } else {
                            0.0
                        };
                        if d.abs() > 0.5 {
                            let dest = if to < 0.0 {
                                (page + 1).min(PANEL_PAGES - 1)
                            } else if to > 0.0 {
                                page.saturating_sub(1)
                            } else {
                                page
                            };
                            self.panel_anim = Some((d, to, ctx.input(|i| i.time), dest));
                            ctx.request_repaint();
                        } else {
                            self.panel_off = 0.0;
                        }
                    }
                    let shift = self.panel_off;
                    if let Some(a) = self.draw_panel_page(ui, &cp, rect, shift, page, c, true) {
                        act = Some(a);
                    }
                    if shift.abs() > 0.5 {
                        // 拖动 / 补完过程中把相邻那页一起画出来，跟手感才成立。
                        // 相邻页只画不接输入，避免它的控件抢走正在拖动的那一页的点击。
                        let (np, off) = if shift < 0.0 {
                            ((page + 1).min(PANEL_PAGES - 1), shift + rect.width())
                        } else {
                            (page.saturating_sub(1), shift - rect.width())
                        };
                        if let Some(a) = self.draw_panel_page(ui, &cp, rect, off, np, c, false) {
                            act = Some(a);
                        }
                    }
                    // 底部分页标签：图标 + 文字，点哪个切哪页；也当页指示器用。
                    // 比一排小圆点好按得多，也顺手把「这页管什么」写在脸上。
                    let ty = top + panel_content;
                    let tw = ((rect.width() - 32.0) / PANEL_PAGES as f32).clamp(72.0, 150.0);
                    let total = tw * PANEL_PAGES as f32;
                    let tx0 = rect.center().x - total * 0.5;
                    for i in 0..PANEL_PAGES {
                        let r = Rect::from_min_size(
                            pos2(tx0 + tw * i as f32, ty),
                            vec2(tw, tabs_h),
                        );
                        let on = page == i;
                        let k = ui.ctx().animate_bool_with_time(
                            egui::Id::unique(("panel_tab", i)),
                            on,
                            PANEL_SECS,
                        );
                        let col = mix(c.dim, c.sel, k);
                        if k > 0.01 {
                            cp.rect_filled(
                                r.shrink2(vec2(6.0, 4.0)),
                                6.0,
                                fade(c.hover, k),
                            );
                        }
                        panel_tab_icon(&cp, i, pos2(r.center().x, r.top() + 16.0), col);
                        cp.text(
                            pos2(r.center().x, r.top() + 36.0),
                            egui::Align2::CENTER_CENTER,
                            ["亮度主题", "字号排版", "翻页操作"][i],
                            egui::FontId::proportional(13.0),
                            col,
                        );
                        if shift.abs() <= 0.5 {
                            let resp = ui.interact(
                                r,
                                ui.scope_id().with(("p_tab", i)),
                                Sense::click(),
                            );
                            if resp.clicked() && !on {
                                act = Some(BarAct::Page(i));
                            }
                        }
                    }
                }
                // 进度条行：章节名 + 上一章/下一章 + 全书进度。
                // 设置面板展开时这一行整个让位：高度收成 0、内容淡出；下面那一行
                // 目录/夜间/设置也一起收起，面板直接落到屏幕底边。三层叠着放，
                // 菜单会高到屏幕一半，7.4 里也是面板盖住这两行。
                if panel_t > 0.001 {
                    // 面板与下方那一行之间的细分隔线，跟 iReader 一致。
                    p.line_segment(
                        [
                            pos2(rect.left(), prog_top),
                            pos2(rect.right(), prog_top),
                        ],
                        egui::Stroke::new(1.0, faint),
                    );
                }
                // 面板每展开一分，进度条行就淡一分、矮一分。
                let pa = (prog_h / row_prog).clamp(0.0, 1.0);
                let pc = BarCols {
                    fg: fade(fg, pa),
                    dim: fade(dim, pa),
                    faint: fade(faint, pa),
                    hover: fade(hover, pa),
                    accent,
                    sel: c.sel,
                };
                // 收起 / 展开途中不接输入：缩到工具栏上方的窄条会跟按钮抢点击。
                let prog_live = pa > 0.99;
                // 不接输入时把命中区挪到屏幕外（零尺寸矩形），控件照画但收不到点击。
                let dead = Rect::from_min_size(pos2(-8.0, -8.0), egui::Vec2::ZERO);
                // 页码不再常驻在进度条上方：菜单里只看进度，具体页码在拖动时由浮窗给出。
                let cy = prog_top + prog_h * 0.5;
                // 进度条行单独裁到自己那一窄条：收起途中控件比行高，不能画到面板底边上。
                let pp = p.with_clip_rect(Rect::from_min_max(
                    pos2(rect.left(), prog_top),
                    pos2(rect.right(), prog_top + prog_h),
                ));
                let arrow = 40.0;
                let prev_r = Rect::from_center_size(
                    pos2(rect.left() + 10.0 + arrow * 0.5, cy),
                    vec2(arrow, 32.0),
                );
                let next_r = Rect::from_center_size(
                    pos2(rect.right() - 10.0 - arrow * 0.5, cy),
                    vec2(arrow, 32.0),
                );
                let track = Rect::from_min_max(
                    pos2(prev_r.right() + 8.0, cy - 2.0),
                    pos2(next_r.left() - 8.0, cy + 2.0),
                );
                let prev_hit = if prog_live { prev_r } else { dead };
                let next_hit = if prog_live { next_r } else { dead };
                let pr = ui.interact(prev_hit, ui.scope_id().with("bar_ch_prev"), Sense::click());
                if pr.hovered() {
                    pp.rect_filled(prev_r, 3.0, pc.hover);
                }
                let cc = prev_r.center();
                pp.add(egui::Shape::convex_polygon(
                    vec![
                        pos2(cc.x + 4.0, cc.y - 7.0),
                        pos2(cc.x + 4.0, cc.y + 7.0),
                        pos2(cc.x - 4.0, cc.y),
                    ],
                    pc.dim,
                    egui::Stroke::NONE,
                ));
                if pr.clicked() {
                    act = Some(BarAct::ChPrev);
                }
                let nr = ui.interact(next_hit, ui.scope_id().with("bar_ch_next"), Sense::click());
                if nr.hovered() {
                    pp.rect_filled(next_r, 3.0, pc.hover);
                }
                let cc = next_r.center();
                pp.add(egui::Shape::convex_polygon(
                    vec![
                        pos2(cc.x - 4.0, cc.y - 7.0),
                        pos2(cc.x - 4.0, cc.y + 7.0),
                        pos2(cc.x + 4.0, cc.y),
                    ],
                    pc.dim,
                    egui::Stroke::NONE,
                ));
                if nr.clicked() {
                    act = Some(BarAct::ChNext);
                }
                pp.rect_filled(track, 2.0, pc.faint);
                let shown = self.seek_drag.unwrap_or(percent.clamp(0.0, 1.0));
                let fill_x = track.left() + track.width() * shown.clamp(0.0, 1.0);
                pp.rect_filled(Rect::from_min_max(track.min, pos2(fill_x, track.max.y)), 2.0, pc.fg);
                pp.circle_filled(pos2(fill_x, cy), 7.0, pc.fg);
                let seek_hit = if prog_live {
                    Rect::from_min_max(
                        pos2(track.left() - 10.0, cy - 16.0),
                        pos2(track.right() + 10.0, cy + 16.0),
                    )
                } else {
                    dead
                };
                let sr = ui.interact(
                    seek_hit,
                    ui.scope_id().with("bar_seek"),
                    Sense::click_and_drag(),
                );
                let mut seek_preview: Option<(usize, usize, String, f32)> = None;
                // 拖动中只更新滑钮与浮窗，松手才跳页：每帧跳页要重新排版目标章，
                // 进度条会卡成一跳一跳，也没法停在想去的某一页上。
                if sr.dragged() {
                    if let Some(pos) = sr.interact_pointer_pos() {
                        let f = ((pos.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
                        self.seek_drag = Some(f);
                        if let Some(r) = self.reader.as_mut() {
                            seek_preview = r.peek_percent(f).map(|(pg, total, t)| (pg, total, t, f));
                        }
                        ctx.request_repaint();
                    }
                } else if sr.drag_stopped() {
                    if let Some(f) = self.seek_drag {
                        // 记下跳转前的位置，跳转后浮窗上的返回按钮靠它回退。
                        if let Some(r) = self.reader.as_ref() {
                            self.seek_from = Some((r.chapter, r.page, ctx.input(|i| i.time)));
                        }
                        if let Some(r) = self.reader.as_mut() {
                            r.jump_to_percent(f);
                        }
                        self.canvas_key = None;
                        // 页数统计还没扫完时跳页会排队：滑钮先停在松手的位置，
                        // 等统计落地、真正跳过去之后再把显示交还给当前进度。
                        if self.reader.as_ref().is_some_and(|r| r.seek_settled()) {
                            self.seek_drag = None;
                        } else {
                            ctx.request_repaint();
                        }
                    }
                } else if sr.clicked() {
                    if let Some(pos) = sr.interact_pointer_pos() {
                        let f = ((pos.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
                        if let Some(r) = self.reader.as_ref() {
                            self.seek_from = Some((r.chapter, r.page, ctx.input(|i| i.time)));
                        }
                        if let Some(r) = self.reader.as_mut() {
                            r.jump_to_percent(f);
                        }
                        self.canvas_key = None;
                    }
                }
                // 排队中的跳页已经落地：清掉预览，滑钮回到真实进度。
                if self.seek_drag.is_some()
                    && !sr.dragged()
                    && self.reader.as_ref().is_some_and(|r| r.seek_settled())
                {
                    self.seek_drag = None;
                }
                // 拖动进度条时，在进度条上方弹出「章节名 + 当前页码/总页码」：
                // 浮窗按文字实际宽度收紧，只做一个小标签，不要一整条宽横幅。
                // 松手跳转后浮窗再留几秒，左侧多一个返回按钮，点它回到跳转前的位置。
                let mut seek_pop_num: Option<String> = None;
                let mut show_back = false;
                if seek_preview.is_none() {
                    if let Some((_, _, t0)) = self.seek_from {
                        let now = ctx.input(|i| i.time);
                        if now - t0 < SEEK_BACK_SECS {
                            if let Some(r) = self.reader.as_mut() {
                                let f = r.book_percent();
                                let (cur, total) = r.book_page();
                                let t = r.chapter_title().to_string();
                                let num = match (cur, total) {
                                    (Some(c), Some(n)) => format!("{c}/{n}"),
                                    (Some(c), None) => format!("{c}/…"),
                                    _ => "…".to_string(),
                                };
                                seek_preview = Some((cur.unwrap_or(0), total.unwrap_or(0), t, f));
                                seek_pop_num = Some(num);
                                show_back = true;
                            }
                            // 到期要自己消失：排一次唤醒，免得浮窗一直挂在那儿。
                            ctx.request_repaint_after(std::time::Duration::from_secs_f64(
                                SEEK_BACK_SECS - (now - t0),
                            ));
                        } else {
                            self.seek_from = None;
                        }
                    }
                }
                if let Some((pg, total, title, f)) = seek_preview {
                    let hx = track.left() + track.width() * f;
                    let num = seek_pop_num.unwrap_or_else(|| format!("{pg}/{total}"));
                    seek_pop = Some((truncate_chars(&title, 24), num, hx, track, show_back));
                }
                // 工具栏：目录 / 日间·夜间主题切换 / 设置。
                // 面板展开时这一行也跟进度条行一样让位：高度收成 0、内容淡出，
                // 面板落到屏幕底边，整条菜单只占一层。
                let is_dark_theme = night_mode;
                let names = [
                    "目录",
                    if is_dark_theme { "日间" } else { "夜间" },
                    "设置",
                ];
                let iw = (rect.width() / names.len() as f32).min(140.0);
                let total_w = iw * names.len() as f32;
                let x0 = rect.center().x - total_w * 0.5;
                // 面板每展开一分，工具栏行就淡一分、矮一分。
                let ta = (tool_h / row_tool).clamp(0.0, 1.0);
                let tool_live = ta > 0.99;
                let tc = BarCols {
                    fg: fade(fg, ta),
                    dim: fade(dim, ta),
                    faint: fade(faint, ta),
                    hover: fade(hover, ta),
                    accent,
                    sel: c.sel,
                };
                // 收起途中同样裁到自己那一窄条，图标不会画到面板底边上。
                let tp = p.with_clip_rect(Rect::from_min_max(
                    pos2(rect.left(), prog_top + prog_h),
                    pos2(rect.right(), rect.bottom()),
                ));
                for (i, name) in names.iter().enumerate() {
                    let r = Rect::from_min_size(
                        pos2(x0 + iw * i as f32, prog_top + prog_h),
                        vec2(iw, row_tool),
                    );
                    // 收起途中不接输入：窄条会跟面板底部的分页标签抢点击。
                    let hit = if tool_live { r } else { dead };
                    let resp = ui.interact(hit, ui.scope_id().with(("bar_btn", i)), Sense::click());
                    if resp.hovered() {
                        tp.rect_filled(r.shrink2(vec2(8.0, 6.0)), 6.0, tc.hover);
                    }
                    let on = match i {
                        1 => is_dark_theme,
                        2 => self.show_panel,
                        _ => false,
                    };
                    let col = if on { tc.accent } else { tc.fg };
                    let kind = match i {
                        0 => 0,
                        1 => {
                            if is_dark_theme {
                                5
                            } else {
                                6
                            }
                        }
                        _ => 4,
                    };
                    bar_icon(&tp, kind, pos2(r.center().x, r.top() + 26.0), col);
                    tp.text(
                        pos2(r.center().x, r.top() + 54.0),
                        egui::Align2::CENTER_CENTER,
                        name,
                        egui::FontId::proportional(15.0),
                        if on { tc.accent } else { tc.dim },
                    );
                    if resp.clicked() {
                        act = Some(match i {
                            0 => BarAct::Toc,
                            1 => BarAct::Night(!is_dark_theme),
                            _ => BarAct::Panel(page),
                        });
                    }
                }
            });

        // 进度条拖动浮窗：画在最上层且不被菜单区域裁剪，
        // 两行布局（上章节名 / 下页码），按文字实际宽度收紧。
        // 跳转后的浮窗左侧多一个返回按钮，点它回到跳转前的位置。
        if let Some((title, num, hx, track, show_back)) = seek_pop {
            let pop_p = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::unique("reader_seek_pop"),
            ));
            let tfont = egui::FontId::proportional(12.5);
            let nfont = egui::FontId::proportional(14.0);
            let tgal = pop_p.layout_no_wrap(title, tfont, dim);
            let ngal = pop_p.layout_no_wrap(num, nfont, fg);
            let pad = vec2(11.0, 7.0);
            let gap = 3.0;
            let btn_w = if show_back { 26.0 } else { 0.0 };
            let w_txt = tgal.size().x.max(ngal.size().x);
            let tgal_h = tgal.size().y;
            let size = vec2(w_txt + btn_w, tgal_h + gap + ngal.size().y) + pad * 2.0;
            let bx = (hx - size.x * 0.5).clamp(
                base.left() + 6.0,
                (base.right() - size.x - 6.0).max(base.left() + 6.0),
            );
            // 浮窗挂在进度条正上方（仿 iReader 的 jump 提示）：横向跟着滑钮走，
            // 不做画布水平居中；垂直方向贴着滑条往上让一个间距，拖动时视线不用离开手指。
            let by = (track.top() - size.y - 10.0).max(base.top() + 6.0);
            let pop = Rect::from_min_size(pos2(bx, by), size);
            let mut back_clicked = false;
            egui::Area::new(egui::Id::unique("reader_seek_pop_area"))
                .order(egui::Order::Tooltip)
                .fixed_pos(pop.min)
                .show(ctx, |ui| {
                    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(rect, 5.0, Color32::from_rgba_unmultiplied(24, 24, 24, a));
                    let mut left = rect.left() + pad.x;
                    if show_back {
                        let br = Rect::from_min_size(
                            pos2(left, rect.center().y - 10.0),
                            vec2(btn_w - 4.0, 20.0),
                        );
                        let resp = ui.interact(
                            br,
                            ui.scope_id().with("seek_back"),
                            Sense::click(),
                        );
                        if resp.hovered() {
                            p.rect_filled(br, 4.0, hover);
                        }
                        // 撤销标记：左向箭头（不带圆圈），点它回到跳转前的位置。
                        let bc = br.center();
                        let st = egui::Stroke::new(1.3, fg);
                        p.line_segment([pos2(bc.x + 4.6, bc.y), pos2(bc.x - 3.2, bc.y)], st);
                        p.line_segment([pos2(bc.x - 0.4, bc.y - 3.4), pos2(bc.x - 3.9, bc.y)], st);
                        p.line_segment([pos2(bc.x - 3.9, bc.y), pos2(bc.x - 0.4, bc.y + 3.4)], st);
                        if resp.clicked() {
                            back_clicked = true;
                        }
                        left += btn_w;
                    }
                    p.galley(pos2(left, rect.top() + pad.y), tgal, dim);
                    p.galley(pos2(left, rect.top() + pad.y + gap + tgal_h), ngal, fg);
                });
            if back_clicked {
                if let Some((ch, pg, _)) = self.seek_from.take() {
                    if let Some(r) = self.reader.as_mut() {
                        if r.chapter != ch {
                            r.load_chapter(ch);
                        }
                        r.goto_page(pg);
                    }
                    self.canvas_key = None;
                }
            }
        }

        if mask_close {
            // 点一下正文：面板和菜单一次性收起（不再分两步关）。
            self.show_panel = false;
            self.panel_off = 0.0;
            self.panel_anim = None;
            self.bars_hidden = true;
        }

        let now = ctx.input(|i| i.time);
        // 菜单开着时在正文横向拖动：先收菜单，再按拖动方向翻页（带翻页动画）。
        if let Some(next) = mask_swipe {
            self.show_panel = false;
            self.panel_off = 0.0;
            self.panel_anim = None;
            self.bars_hidden = true;
            self.turn_page(next, now);
        }
        match act {
            Some(BarAct::Back) => self.begin_close(now),
            Some(BarAct::Toc) => {
                self.sidebar = !self.sidebar;
                // 目录侧栏铺满整页高，压在设置面板上会把它挡掉大半：
                // 两套弹出层互斥，开目录就把面板收回去。
                if self.sidebar {
                    self.show_panel = false;
                    self.panel_off = 0.0;
                    self.panel_anim = None;
                }
            }
            Some(BarAct::Search) => self.show_search = !self.show_search,
            Some(BarAct::Pin) => {
                self.settings.top = !self.settings.top;
                self.apply_top();
                self.settings.save();
            }
            Some(BarAct::Panel(i)) => {
                let was_open = self.show_panel;
                if was_open && self.panel_page == i {
                    self.show_panel = false;
                    self.panel_off = 0.0;
                    self.panel_anim = None;
                } else {
                    self.show_panel = true;
                    // 打开设置面板时把目录侧栏缩回去：侧栏从左侧铺满整页高，
                    // 面板从底部铺满整宽，两者叠在一起会互相遮住（7.4 里点设置就是
                    // 直接把章节条那一层盖掉，只留面板 + 工具栏两层）。
                    self.sidebar = false;
                    if self.panel_page != i {
                        let w = base.width();
                        self.panel_off = 0.0;
                        if was_open && i.abs_diff(self.panel_page) == 1 {
                            // 面板已经开着：横向平移切页，和拖动切页同一种手感。
                            // 只有相邻页才滑——跨页直选时画不出被跨过的中间页，
                            // 硬滑过去会露出空档，直接落位更干净。
                            self.panel_anim =
                                Some((0.0, if i > self.panel_page { -w } else { w }, now, i));
                        } else {
                            // 刚展开、或隔页直选：直接落在目标页，
                            // 不把展开和切页两种动画叠在一起。
                            self.panel_page = i;
                            self.panel_anim = None;
                        }
                        // 记住这一页：下次打开面板直接落在这儿。
                        self.settings.panel_page = i as u8;
                        self.settings.save();
                    }
                }
            }
            Some(BarAct::Page(i)) => {
                if i != self.panel_page {
                    let w = base.width();
                    self.panel_off = 0.0;
                    if i.abs_diff(self.panel_page) == 1 {
                        self.panel_anim =
                            Some((0.0, if i > self.panel_page { -w } else { w }, now, i));
                    } else {
                        // 底部标签允许 0↔2 直选：直接落位，不做一段画不出中间页的滑动。
                        self.panel_page = i;
                        self.panel_anim = None;
                    }
                    self.settings.panel_page = i as u8;
                    self.settings.save();
                }
            }
            Some(BarAct::ChPrev) | Some(BarAct::ChNext) => {
                let next = matches!(&act, Some(BarAct::ChNext));
                // 跳章也走翻页动画：动画期间新旧两章同框、章节名与页码交叉淡化，
                // 不再硬切，翻页那一刻不会整块跳变闪一下。
                self.turn_chapter(next, now);
            }
            Some(BarAct::Bright(v)) => {
                // 拖动亮度滑条是明确的「我要手动调」意图，顺手关掉系统亮度按钮，
                // 否则滑条在按钮开启期间毫无反馈，像是坏了。
                self.settings.bright = v.clamp(0.25, 1.0);
                self.settings.sys_bright = false;
                self.settings.save();
            }
            Some(BarAct::SysBright(on)) => {
                self.settings.sys_bright = on;
                self.settings.save();
                // 亮度层是每帧叠在画面上的，不缓存进画布纹理，直接要一帧即可。
                self.ctx.request_repaint();
            }
            Some(BarAct::Font(v)) => {
                self.settings.size = v.clamp(FONT_SIZE_MIN, FONT_SIZE_MAX);
                self.settings.save();
                self.apply_read_style();
            }
            Some(BarAct::Preset(i)) => {
                if self.settings.preset_index() != Some(i as usize) {
                    self.settings.apply_preset(i as usize);
                    self.settings.save();
                    self.apply_read_style();
                }
            }
            Some(BarAct::TypoCustomOpen) => {
                // 细项滑条全在弹窗里，面板上只留这一个入口：翻页起手不会蹭到滑条。
                self.show_typo_custom = true;
            }
            Some(BarAct::TypoSlot(i)) => {
                if self.settings.apply_typo_slot(i as usize) {
                    self.settings.save();
                    self.apply_read_style();
                }
            }
            Some(BarAct::Theme(i)) => {
                // 下标等于日间主题数量时代表「自定义」配色。
                self.settings.theme = i.min(theme::DAY.len() as u8);
                self.settings.night_mode = false;
                self.settings.save();
                self.canvas_key = None;
                if i as usize >= theme::DAY.len() {
                    // 点「自定义」色卡顺手弹出设置窗口：调底色 / 字色的取色器在那儿，
                    // 不用再退出面板、点菜单找一遍。
                    // 先把正文上的浮窗收干净，弹窗之间不叠着互相干扰。
                    self.commit_note();
                    self.aside_pop = None;
                    self.menu = None;
                    self.show_settings = true;
                }
            }
            Some(BarAct::NightTheme(i)) => {
                self.settings.night = i.min(theme::NIGHT.len() as u8 - 1);
                self.settings.night_mode = true;
                self.settings.save();
                self.canvas_key = None;
            }
            Some(BarAct::Night(on)) => {
                self.settings.night_mode = on;
                self.settings.save();
                self.canvas_key = None;
            }
            Some(BarAct::Anim(i)) => {
                self.settings.anim = i.min(2);
                self.settings.save();
                // 切到「无动作」时把进行中的翻页动画直接落位，免得停在半路。
                if self.settings.anim == 2 {
                    self.flush_flip();
                    self.anim = None;
                }
            }
            Some(BarAct::SwipeBack) => {
                self.settings.swipe_back = !self.settings.swipe_back;
                self.settings.save();
            }
            Some(BarAct::Zone(v)) => {
                // 热区按 1% 一档：连续浮点值看不出差别，还会让命中边界每帧微动。
                let v = ((v * 100.0).round() / 100.0).clamp(ZONE_MIN, ZONE_MAX);
                if (v - self.settings.zone).abs() > 0.004 {
                    self.settings.zone = v;
                    self.settings.save();
                    if let Some(r) = &mut self.reader {
                        r.zone = v;
                    }
                }
            }
            Some(BarAct::UiScale(v)) => {
                // 界面缩放改的是全局 zoom：拖动会带着控件一起跑，所以面板里用步进按钮。
                let v = ((v * 20.0).round() / 20.0).clamp(UI_SCALE_MIN, UI_SCALE_MAX);
                if (v - self.settings.ui_scale).abs() > 1e-3 {
                    self.settings.ui_scale = v;
                    self.settings.save();
                }
            }
            Some(BarAct::FontPick(f)) => {
                if f != self.settings.font {
                    self.settings.font = f;
                    self.settings.save();
                    let px = self.settings.size * (96.0 / 72.0);
                    let fam = if self.settings.font.is_empty() {
                        None
                    } else {
                        Some(self.settings.font.as_str())
                    };
                    let fonts = crate::render::glyph::load(self.font_db.clone(), px, fam, fam);
                    if let (Some(fs), Some(r)) = (fonts, self.renderer.as_mut()) {
                        r.set_fonts(fs);
                    }
                    // 预载线程持有自己的字体库句柄：换了字体族要重建，
                    // 否则后台画出来的页还是旧字形的纹理。插图缓存照旧共享，
                    // 换字体不该让已解好的插图作废。
                    self.prefetcher = self.renderer.as_ref().map(|r| {
                        crate::render::prefetch::PagePrefetcher::new(r.fonts.clone(), r.store.clone())
                    });
                    self.prefetch_slots.clear();
                    self.prefetch_view = None;
                    let pref = if self.settings.font.is_empty() {
                        None
                    } else {
                        Some(self.settings.font.clone())
                    };
                    install_fonts(ctx, &self.font_db, pref.as_deref());
                    if let Some(renderer) = &mut self.renderer {
                        let styles = renderer.build_styles(self.settings.size);
                        if let Some(r) = &mut self.reader {
                            r.styles = styles;
                            r.spacing = self.settings.spacing;
                            r.zone = self.settings.zone;
                            r.pages_sig = None;
                            r.relayout(None);
                        }
                    }
                    self.canvas_key = None;
                }
            }
            None => {}
        }
    }
    /// 画设置面板的某一页（按 off 水平偏移，供切页拖动时绘制相邻页）。
    /// `live` 为 false 时只画不接受输入：拖动 / 补完过程中露出的那一页不该抢点击。
    fn draw_panel_page(
        &mut self,
        ui: &mut egui::Ui,
        cp: &egui::Painter,
        base: Rect,
        off: f32,
        page: usize,
        c: BarCols,
        live: bool,
    ) -> Option<BarAct> {
        // 内容居中限宽：不铺到屏幕边框，两侧留白。
        let w = (base.width() - 48.0).clamp(220.0, 420.0);
        let left = base.center().x - w * 0.5 + off;
        let right = left + w;
        // 三页按 iReader 7.4 的分页顺序排：
        // 第一页亮度主题（亮度 + 系统亮度开关 + 色卡 + 显示信息占位），
        // 第二页字号排版（字号字体 + 三档预设 + 自定义入口 + 已存方案），
        // 第三页翻页操作（翻页动画 / 翻页热区 / 上滑返回 / 界面大小）。
        // 排版细项滑条全部搬进「自定义排版」弹窗，面板上只留按钮：
        // 第二页原来六行滑条挤在一起，翻页起手经常蹭到，现在是三行稀控件。
        // 面板高度三页一致，行数少的页整体垂直居中，切页时控件不会上下跳。
        let content_h = 240.0;
        let row_h = 52.0f32;
        let rows = match page {
            0 => 3.0,
            1 => 3.0,
            _ => 4.0,
        };
        let y0 = base.top() + (content_h - row_h * rows) * 0.5;
        let row = |k: f32| {
            Rect::from_min_max(
                pos2(left, y0 + row_h * k),
                pos2(right, y0 + row_h * (k + 1.0)),
            )
        };
        let mut act: Option<BarAct> = None;
        // 选中态统一用蓝色描边：iReader 的色卡高亮就是蓝框，
        // 面板强调色是暖橙，画在羊皮纸 / 护眼这类底色上会糊成一片。
        let sel = c.sel;
        if page == 0 {
            // 第一行：最左侧一个模式按钮，在「系统亮度」与「滑条亮度」之间切。
            // 系统模式跟随屏幕亮度，滑条只做记忆；一拖滑条就自动切回滑条模式
            // （在 BarAct::Bright 里处理，否则按钮开着时滑条毫无反馈，像坏了）。
            let br_row = row(0.0);
            let btn_w = 84.0;
            let btn_r = Rect::from_min_size(
                pos2(br_row.left(), br_row.center().y - 15.0),
                vec2(btn_w, 30.0),
            );
            let sys_on = self.settings.sys_bright;
            let k = ui.ctx().animate_bool_with_time(
                egui::Id::unique("panel_bright_mode"),
                sys_on,
                PANEL_SECS,
            );
            cp.rect_filled(btn_r, 6.0, mix(c.hover, sel.gamma_multiply(0.22), k));
            cp.rect_stroke(
                btn_r,
                6.0,
                egui::Stroke::new(1.0, mix(c.faint, sel, k)),
                egui::StrokeKind::Inside,
            );
            // 系统模式画太阳（跟随屏幕），滑条模式画一根带滑块的短线。
            let ic = pos2(btn_r.left() + 16.0, btn_r.center().y);
            if k > 0.5 {
                bar_icon(&cp, 5, ic, mix(c.dim, sel, k));
            } else {
                cp.line_segment(
                    [pos2(ic.x - 8.0, ic.y), pos2(ic.x + 8.0, ic.y)],
                    egui::Stroke::new(1.6, c.dim),
                );
                cp.circle_filled(pos2(ic.x + 2.0, ic.y), 3.4, c.dim);
            }
            cp.text(
                pos2(btn_r.left() + 30.0, btn_r.center().y),
                egui::Align2::LEFT_CENTER,
                if sys_on { "系统" } else { "滑条" },
                egui::FontId::proportional(13.5),
                mix(c.fg, sel, k),
            );
            if live {
                let resp = ui.interact(btn_r, ui.scope_id().with("p_sys_bright"), Sense::click());
                if resp.clicked() {
                    act = Some(BarAct::SysBright(!sys_on));
                }
            }
            // 亮度滑条从按钮右侧铺到行尾；系统模式时滑条走灰（它只在做记忆）。
            let slider_row = Rect::from_min_max(
                pos2(btn_r.right() + 10.0, br_row.min.y),
                br_row.max,
            );
            let sc = if sys_on {
                BarCols {
                    fg: c.dim,
                    dim: c.dim,
                    accent: fade(c.fg, 0.35),
                    ..c
                }
            } else {
                c
            };
            if let Some(v) = bar_slider(
                ui,
                cp,
                slider_row,
                "",
                self.settings.bright,
                0.25,
                1.0,
                &format!("{}%", (self.settings.bright * 100.0).round() as i32),
                sc,
                ui.scope_id().with(("p_bright", page)),
                live,
            ) {
                act = Some(BarAct::Bright(v));
            }
            // 第二行：主题色卡。最左边是日间 / 夜间切换，右边一排正方形色卡，
            // 选中的那张用蓝框圈住（内外双描边，深底浅底都看得清）。
            let tr = row(1.0);
            let night = self.settings.night_mode;
            let seg_w = 76.0;
            let seg_r = Rect::from_min_size(
                pos2(tr.left(), tr.center().y - 15.0),
                vec2(seg_w, 30.0),
            );
            for i in 0..2 {
                let half = seg_r.width() * 0.5;
                let r = Rect::from_min_size(
                    pos2(seg_r.left() + half * i as f32, seg_r.top()),
                    vec2(half, seg_r.height()),
                );
                let on = (i == 1) == night;
                let k = ui.ctx().animate_bool_with_time(
                    egui::Id::unique(("panel_daynight", i)),
                    on,
                    PANEL_SECS,
                );
                cp.rect_filled(r, 5.0, mix(c.hover, sel.gamma_multiply(0.22), k));
                cp.text(
                    r.center(),
                    egui::Align2::CENTER_CENTER,
                    if i == 0 { "日间" } else { "夜间" },
                    egui::FontId::proportional(13.0),
                    mix(c.dim, sel, k),
                );
                if live {
                    let resp =
                        ui.interact(r, ui.scope_id().with(("p_daynight", i)), Sense::click());
                    if resp.clicked() && !on {
                        act = Some(BarAct::Night(i == 1));
                    }
                }
            }
            // 色卡：日间主题多一张「自定义」卡，排在原版主题之后。
            let list: &'static [theme::Theme] = if night { &theme::NIGHT } else { &theme::DAY };
            let n = list.len() + if night { 0 } else { 1 };
            let cur = if night {
                self.settings.night
            } else {
                self.settings.theme
            } as usize;
            let x_start = seg_r.right() + 10.0;
            let avail = (tr.right() - x_start).max(1.0);
            let gap = 6.0f32;
            let side = (((avail - gap * (n - 1) as f32) / n as f32).floor())
                .clamp(12.0, 36.0)
                .min(tr.height() - 8.0);
            let total = side * n as f32 + gap * (n - 1) as f32;
            let x0 = x_start + ((avail - total) * 0.5).max(0.0);
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            for i in 0..n {
                let r = Rect::from_min_size(
                    pos2(x0 + (side + gap) * i as f32, tr.center().y - side * 0.5),
                    vec2(side, side),
                );
                if i < list.len() {
                    let t = &list[i];
                    match self.theme_thumb(ui.ctx(), night, i) {
                        Some(tex) => {
                            cp.image(tex.id(), r, uv, Color32::WHITE);
                        }
                        None => {
                            cp.rect_filled(r, 6.0, Color32::from_rgb(t.bg[0], t.bg[1], t.bg[2]));
                        }
                    }
                } else {
                    // 自定义色卡：底色 + 几道字色示意线（同样是正方形）。
                    let b = self.settings.custom_bg;
                    let f = self.settings.custom_fg;
                    cp.rect_filled(r, 6.0, Color32::from_rgb(b[0], b[1], b[2]));
                    let lh = (side / 9.0).max(1.5);
                    for k in 0..3 {
                        let y = r.top() + side * 0.28 + lh * 2.0 * k as f32;
                        cp.line_segment(
                            [
                                pos2(r.left() + side * 0.22, y),
                                pos2(r.right() - side * 0.22, y),
                            ],
                            egui::Stroke::new(lh, Color32::from_rgb(f[0], f[1], f[2])),
                        );
                    }
                }
                let on = cur == i;
                cp.rect_stroke(
                    r,
                    6.0,
                    egui::Stroke::new(
                        if on { 2.0 } else { 1.0 },
                        if on { sel } else { c.faint },
                    ),
                    egui::StrokeKind::Inside,
                );
                if on {
                    cp.rect_stroke(
                        r.expand(2.0),
                        8.0,
                        egui::Stroke::new(1.5, sel),
                        egui::StrokeKind::Outside,
                    );
                }
                if live {
                    let resp = ui.interact(
                        r.expand(3.0),
                        ui.scope_id().with(("p_theme", night, i)),
                        Sense::click(),
                    );
                    if resp.clicked() {
                        act = Some(if night {
                            BarAct::NightTheme(i as u8)
                        } else {
                            BarAct::Theme(i as u8)
                        });
                    }
                }
            }
            // 第三行：显示信息（预留位）。先占住这块 UI，
            // 之后放阅读进度 / 剩余时间 / 字数之类，不影响现在的版式。
            let ir = row(2.0);
            cp.text(
                pos2(ir.left(), ir.center().y),
                egui::Align2::LEFT_CENTER,
                "显示信息",
                egui::FontId::proportional(14.0),
                c.fg,
            );
            cp.text(
                pos2(ir.right(), ir.center().y),
                egui::Align2::RIGHT_CENTER,
                "预留",
                egui::FontId::proportional(13.0),
                c.faint,
            );
        } else if page == 1 {
            // 字号与字体同一行：左侧字号滑条，右侧字体下拉框（不再单列「字体」标签）。
            let sr = row(0.0);
            let cy = sr.center().y;
            cp.text(
                pos2(sr.left(), cy),
                egui::Align2::LEFT_CENTER,
                "字号",
                egui::FontId::proportional(14.0),
                c.fg,
            );
            let combo_w = 112.0f32;
            let track = Rect::from_min_max(
                pos2(sr.left() + 46.0, cy - 2.0),
                pos2(sr.right() - combo_w - 44.0, cy + 2.0),
            );
            let k = ((self.settings.size - FONT_SIZE_MIN) / (FONT_SIZE_MAX - FONT_SIZE_MIN))
                .clamp(0.0, 1.0);
            cp.rect_filled(track, 2.0, c.faint);
            let hx = track.left() + track.width() * k;
            cp.rect_filled(
                Rect::from_min_max(track.min, pos2(hx, track.max.y)),
                2.0,
                c.accent,
            );
            cp.circle_filled(pos2(hx, cy), 6.5, c.fg);
            cp.text(
                pos2(track.right() + 25.0, cy),
                egui::Align2::CENTER_CENTER,
                &format!("{:.0}", self.settings.size),
                egui::FontId::proportional(13.5),
                c.dim,
            );
            let size_hit = Rect::from_min_max(
                pos2(track.left() - 10.0, cy - 16.0),
                pos2(track.right() + 10.0, cy + 16.0),
            );
            if live {
                let size_resp = ui.interact(
                    size_hit,
                    ui.scope_id().with(("p_size", page)),
                    Sense::click_and_drag(),
                );
                if size_resp.dragged() || size_resp.clicked() {
                    if let Some(p) = size_resp.interact_pointer_pos() {
                        let f = ((p.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
                        act = Some(BarAct::Font(
                            FONT_SIZE_MIN + (FONT_SIZE_MAX - FONT_SIZE_MIN) * f,
                        ));
                    }
                }
            }
            // 字体：沿用原有的字体下拉框，靠在这同一行的右端。
            let box_rect = Rect::from_min_max(
                pos2(sr.right() - combo_w, cy - 15.0),
                pos2(sr.right(), cy + 15.0),
            );
            let auto_on = self.settings.font.is_empty();
            let cur = if auto_on {
                "自动".to_string()
            } else {
                self.settings.font.clone()
            };
            let cur_font = self.settings.font.clone();
            let list = self.fonts_list.clone();
            let mut pick: Option<String> = None;
            if live {
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(box_rect)
                        .layout(egui::Layout::right_to_left(egui::Align::Center)),
                    |ui| {
                        egui::ComboBox::from_id_salt(("panel_font", page))
                            .selected_text(egui::RichText::new(cur.clone()).size(13.5))
                            .width((box_rect.width() - 6.0).max(60.0))
                            .show_ui(ui, |ui| {
                                ui.set_min_width(190.0);
                                if ui.selectable_label(auto_on, "自动").clicked() {
                                    pick = Some(String::new());
                                }
                                egui::ScrollArea::vertical()
                                    .max_height(240.0)
                                    .show(ui, |ui| {
                                        for f in &list {
                                            let on = cur_font == *f;
                                            if ui.selectable_label(on, f).clicked() {
                                                pick = Some(f.clone());
                                            }
                                        }
                                    });
                            });
                    },
                );
            } else {
                // 非活动页（拖动中露出的一页）只画静态外观，但版式与下拉框保持一致，
                // 动画落地时不会突然变样。
                cp.rect_filled(box_rect, 5.0, c.hover);
                cp.text(
                    pos2(box_rect.left() + 8.0, box_rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    &cur,
                    egui::FontId::proportional(13.5),
                    c.dim,
                );
                let ax = box_rect.right() - 12.0;
                let ay = box_rect.center().y;
                cp.add(egui::Shape::convex_polygon(
                    vec![
                        pos2(ax - 4.0, ay - 2.0),
                        pos2(ax + 4.0, ay - 2.0),
                        pos2(ax, ay + 3.0),
                    ],
                    c.dim,
                    egui::Stroke::NONE,
                ));
            }
            if let Some(f) = pick {
                act = Some(BarAct::FontPick(f));
            }
            // 第二行：三档预设 + 自定义入口。自定义只负责打开弹窗，
            // 行距 / 段距 / 缩进 / 边距这些滑条全在弹窗里，面板上不再出现连续滑条，
            // 翻页起手就不会蹭到滑条（原来第二页六行滑条挤在一起，就是误触的来源）。
            let pr = row(1.0);
            let lab = cp.text(
                pos2(pr.left(), pr.center().y),
                egui::Align2::LEFT_CENTER,
                "排版",
                egui::FontId::proportional(14.0),
                c.fg,
            );
            let gap = 8.0;
            let pw = (((pr.right() - lab.right() - 12.0) - gap * 3.0) / 4.0).clamp(38.0, 64.0);
            let x0 = pr.right() - pw * 4.0 - gap * 3.0;
            let cur_preset = self.settings.preset_index();
            for i in 0..4 {
                let name = if i < 3 {
                    TYPO_PRESETS[i].name
                } else {
                    "自定义"
                };
                let r = Rect::from_min_size(
                    pos2(x0 + (pw + gap) * i as f32, pr.center().y - 15.0),
                    vec2(pw, 30.0),
                );
                let on = if i < 3 {
                    cur_preset == Some(i)
                } else {
                    self.settings.typo_custom
                };
                // 与翻页动画的分段控件同一套过渡：套用预设后高亮跟着参数走。
                let k = ui.ctx().animate_bool_with_time(
                    egui::Id::unique(("panel_preset_seg", i)),
                    on,
                    PANEL_SECS,
                );
                cp.rect_filled(r, 6.0, mix(c.hover, sel.gamma_multiply(0.22), k));
                cp.rect_stroke(
                    r,
                    6.0,
                    egui::Stroke::new(1.0, mix(c.faint, sel, k)),
                    egui::StrokeKind::Inside,
                );
                cp.text(
                    r.center(),
                    egui::Align2::CENTER_CENTER,
                    name,
                    egui::FontId::proportional(13.0),
                    mix(c.fg, sel, k),
                );
                if live {
                    let resp =
                        ui.interact(r, ui.scope_id().with(("p_preset", i)), Sense::click());
                    if resp.clicked() {
                        act = Some(if i < 3 {
                            BarAct::Preset(i as u8)
                        } else {
                            BarAct::TypoCustomOpen
                        });
                    }
                }
            }
            // 第三行：已保存的自定义方案名，点哪个就套哪套；没有就提示去自定义里存。
            let sr2 = row(2.0);
            cp.text(
                pos2(sr2.left(), sr2.center().y),
                egui::Align2::LEFT_CENTER,
                "方案",
                egui::FontId::proportional(14.0),
                c.fg,
            );
            let x_start = sr2.left() + 38.0;
            let gap = 8.0f32;
            let cw = (((sr2.right() - x_start) - gap * 2.0) / 3.0).clamp(44.0, 112.0);
            let mut shown = 0usize;
            for i in 0..TYPO_SLOTS {
                let name = match self.settings.typo_slot_name(i) {
                    Some(n) => n.to_string(),
                    None => continue,
                };
                let r = Rect::from_min_size(
                    pos2(x_start + (cw + gap) * shown as f32, sr2.center().y - 15.0),
                    vec2(cw, 30.0),
                );
                let on = self.settings.matches_typo_slot(i);
                let k = ui.ctx().animate_bool_with_time(
                    egui::Id::unique(("panel_slot", i)),
                    on,
                    PANEL_SECS,
                );
                cp.rect_filled(r, 6.0, mix(c.hover, sel.gamma_multiply(0.22), k));
                cp.rect_stroke(
                    r,
                    6.0,
                    egui::Stroke::new(1.0, mix(c.faint, sel, k)),
                    egui::StrokeKind::Inside,
                );
                cp.text(
                    r.center(),
                    egui::Align2::CENTER_CENTER,
                    truncate_chars(&name, ((cw / 12.0) as usize).max(3)),
                    egui::FontId::proportional(13.0),
                    mix(c.dim, sel, k),
                );
                if live {
                    let resp = ui.interact(
                        r,
                        ui.scope_id().with(("p_slot", i)),
                        Sense::click(),
                    );
                    if resp.clicked() {
                        act = Some(BarAct::TypoSlot(i as u8));
                    }
                }
                shown += 1;
            }
            if shown == 0 {
                cp.text(
                    pos2(sr2.right(), sr2.center().y),
                    egui::Align2::RIGHT_CENTER,
                    "暂无方案（在自定义弹窗里保存）",
                    egui::FontId::proportional(13.0),
                    c.faint,
                );
            }
        } else {
            // 第三页：翻页动画 / 翻页热区 / 上滑返回 / 界面大小。
            // 这些是「怎么翻、怎么点」的操作项，不沿用 7.4 的排版样式，按现在这套控件来。
            let r0 = row(0.0);
            cp.text(
                pos2(r0.left(), r0.center().y),
                egui::Align2::LEFT_CENTER,
                "翻页动画",
                egui::FontId::proportional(14.0),
                c.fg,
            );
            let gap = 8.0;
            let pw = 56.0;
            let x0 = r0.right() - pw * 3.0 - gap * 2.0;
            for (i, name) in ["滑动", "仿真", "无动作"].iter().enumerate() {
                let r = Rect::from_min_size(
                    pos2(x0 + (pw + gap) * i as f32, r0.center().y - 15.0),
                    vec2(pw, 30.0),
                );
                let on = self.settings.anim as usize == i;
                // 选中态做过渡：在「滑动 / 仿真」之间点一下不会硬跳。
                // 用固定 id（不跟页号绑定），切页后重新画这一页时动画不会从头重放。
                let k = ui.ctx().animate_bool_with_time(
                    egui::Id::unique(("panel_anim_seg", i)),
                    on,
                    PANEL_SECS,
                );
                cp.rect_filled(r, 6.0, mix(c.hover, sel.gamma_multiply(0.22), k));
                cp.rect_stroke(
                    r,
                    6.0,
                    egui::Stroke::new(1.0, mix(c.faint, sel, k)),
                    egui::StrokeKind::Inside,
                );
                cp.text(
                    r.center(),
                    egui::Align2::CENTER_CENTER,
                    name,
                    egui::FontId::proportional(13.5),
                    mix(c.fg, sel, k),
                );
                if live {
                    let resp = ui.interact(r, ui.scope_id().with(("p_anim", i)), Sense::click());
                    if resp.clicked() {
                        act = Some(BarAct::Anim(i as u8));
                    }
                }
            }
            // 翻页热区：点屏幕左右多大一块算翻页。
            if let Some(v) = bar_slider(
                ui,
                cp,
                row(1.0),
                "翻页热区",
                self.settings.zone,
                ZONE_MIN,
                ZONE_MAX,
                &format!("{:.0}%", self.settings.zone * 100.0),
                c,
                ui.scope_id().with(("p_zone", page)),
                live,
            ) {
                act = Some(BarAct::Zone(v));
            }
            // 上滑返回书架。开关配色不走主题强调色（橙色在深底上像块脏斑），
            // 改成中性蓝：轨道是淡蓝底，滑块是白，开/关只靠底色深浅与滑块位置区分。
            let sr = row(2.0);
            cp.text(
                pos2(sr.left(), sr.center().y),
                egui::Align2::LEFT_CENTER,
                "上滑返回书架",
                egui::FontId::proportional(14.0),
                c.fg,
            );
            let on_k = ui.ctx().animate_bool_with_time(
                egui::Id::unique("panel_swipe_anim"),
                self.settings.swipe_back,
                PANEL_SECS,
            );
            let sw = Rect::from_center_size(
                pos2(sr.right() - 26.0, sr.center().y),
                vec2(52.0, 26.0),
            );
            let track_off = mix(c.faint, Color32::WHITE, 0.35);
            let track_on = Color32::from_rgb(0x4C, 0x8D, 0xE8);
            cp.rect_filled(sw, 13.0, mix(track_off, track_on, on_k));
            let kx = sw.left() + 13.0 + (sw.width() - 26.0) * on_k;
            cp.circle_filled(pos2(kx, sw.center().y), 11.0, Color32::WHITE);
            if live {
                let resp = ui.interact(sw, ui.scope_id().with("p_swipe"), Sense::click());
                if resp.clicked() {
                    act = Some(BarAct::SwipeBack);
                }
            }
            // 界面大小：步进按钮而不是滑条 —— 缩放会即时改变整个界面的布局，
            // 用滑条拖的时候控件会跟着缩放跑，根本追不上；点按加一档反而稳。
            let ur = row(3.0);
            cp.text(
                pos2(ur.left(), ur.center().y),
                egui::Align2::LEFT_CENTER,
                "界面大小",
                egui::FontId::proportional(14.0),
                c.fg,
            );
            let scale = self.settings.ui_scale.clamp(UI_SCALE_MIN, UI_SCALE_MAX);
            let val = cp.text(
                pos2(ur.right(), ur.center().y),
                egui::Align2::RIGHT_CENTER,
                &format!("{}%", (scale * 100.0).round() as i32),
                egui::FontId::proportional(13.5),
                c.dim,
            );
            let bw = 30.0;
            let plus = Rect::from_center_size(
                pos2(val.left() - 24.0, ur.center().y),
                vec2(bw, bw),
            );
            let minus = Rect::from_center_size(
                pos2(plus.left() - 8.0 - bw * 0.5, ur.center().y),
                vec2(bw, bw),
            );
            for (i, r) in [minus, plus].iter().enumerate() {
                cp.rect_filled(*r, 5.0, c.hover);
                cp.rect_stroke(
                    *r,
                    5.0,
                    egui::Stroke::new(1.0, c.faint),
                    egui::StrokeKind::Inside,
                );
                let m = 8.0;
                cp.line_segment(
                    [
                        pos2(r.center().x - m, r.center().y),
                        pos2(r.center().x + m, r.center().y),
                    ],
                    egui::Stroke::new(1.4, c.fg),
                );
                if i == 1 {
                    cp.line_segment(
                        [
                        pos2(r.center().x, r.center().y - m),
                        pos2(r.center().x, r.center().y + m),
                        ],
                        egui::Stroke::new(1.4, c.fg),
                    );
                }
                if live {
                    let resp = ui.interact(
                        *r,
                        ui.scope_id().with(("p_scale", i)),
                        Sense::click(),
                    );
                    if resp.clicked() {
                        let step = if i == 0 { -0.05 } else { 0.05 };
                        act = Some(BarAct::UiScale(scale + step));
                    }
                }
            }
        }
        // 行间细分隔线：iReader 的排版面板每行之间压着一条极淡的分隔线，
        // 行距收紧后靠它划出行界，比靠堆行间距省高度。
        for k in 1..rows as usize {
            let y = y0 + row_h * k as f32;
            cp.line_segment(
                [pos2(left, y), pos2(right, y)],
                egui::Stroke::new(1.0, fade(c.faint, 0.5)),
            );
        }
        act
    }
    fn toc_drawer(&mut self, ctx: &egui::Context, th: theme::Theme) {
        let base = match self.canvas_rect {
            Some(r) => r,
            None => return,
        };
        let now = ctx.input(|i| i.time);
        let goal = if self.sidebar { 1.0f32 } else { 0.0 };
        if (goal - self.drawer_goal).abs() > f32::EPSILON {
            self.drawer_from = self.drawer;
            self.drawer_goal = goal;
            self.drawer_t0 = now;
        }
        let k = ((now - self.drawer_t0) / DRAWER_SECS) as f32;
        if k >= 1.0 {
            self.drawer = goal;
        } else {
            let e = 1.0 - (1.0 - k).powi(3);
            self.drawer = self.drawer_from + (goal - self.drawer_from) * e;
            ctx.request_repaint();
        }
        let t = self.drawer;
        if t <= 0.0 {
            return;
        }
        let bg = th.bg;
        let bgc = Color32::from_rgb(bg[0], bg[1], bg[2]);
        let acc = accent(th);
        let cur = self.reader.as_ref().map(|r| r.chapter).unwrap_or(0);
        let toc = self.reader.as_ref().map(|r| r.book.toc.clone()).unwrap_or_default();
        let collapsed = self.settings.toc_collapsed.clone();
        let mut flat: Vec<TocRow> = Vec::new();
        if let Some(r) = &self.reader {
            collect_toc(&r.book, &toc, 0, cur, &collapsed, &mut flat);
        }
        let mut jump: Option<(usize, String)> = None;
        let mut jump_mark: Option<(usize, usize)> = None;
        let mut del_mark: Option<(usize, usize)> = None;
        let mut jump_note: Option<(usize, usize)> = None;
        let mut close = false;
        let mut toggle: Option<String> = None;
        let mut tab = self.toc_tab;
        // 书签文案（章节名 + 页码）随排版变化，打开侧栏时按当前排版把全部书签刷新到最新。
        if let Some(rd) = self.reader.as_ref() {
            let key = self.cur_key.clone();
            let cur = rd.chapter;
            self.marks
                .relabel(&key, |ch, off| mark_label_at(rd, cur, ch, off));
        }
        let marks = self.marks.list(&self.cur_key).to_vec();
        let mark_labels: Vec<String> = {
            let rd = self.reader.as_ref();
            marks.iter().map(|m| mark_row_label(m, cur, rd)).collect()
        };
        let notes = self.notes.list(&self.cur_key).to_vec();
        let ch_titles: Vec<String> = self
            .reader
            .as_ref()
            .map(|r| r.book.chapters.iter().map(|c| c.title.clone()).collect())
            .unwrap_or_default();
        let (title, creator) = match &self.reader {
            Some(r) => (r.book.title.clone(), r.book.creator.clone()),
            None => (String::new(), String::new()),
        };
        let w = self.settings.toc_w.clamp(200.0, 400.0);

        egui::Area::new(egui::Id::unique("toc_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(base.min)
            .show(ctx, |ui| {
                let (r, resp) = ui.allocate_exact_size(base.size(), Sense::click());
                ui.painter()
                    .rect_filled(r, 0.0, Color32::from_black_alpha((72.0 * t) as u8));
                if resp.clicked() {
                    close = true;
                }
            });

        let x = base.left() - w + w * t;
        egui::Area::new(egui::Id::unique("toc_drawer"))
            .order(egui::Order::Tooltip)
            .fixed_pos(pos2(x, base.top()))
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(bgc)
                    .inner_margin(egui::Margin {
                        left: 2,
                        right: 12,
                        top: 10,
                        bottom: 10,
                    })
                    .show(ui, |ui| {
                        ui.set_min_height(base.height() - 20.0);
                        ui.set_width(w - 14.0);
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            ui.set_width((w - 14.0).max(80.0));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&title)
                                        .size(16.0)
                                        .strong()
                                        .color(acc),
                                )
                                .wrap(),
                            );
                            if !creator.is_empty() {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&creator).size(12.0).weak(),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                        ui.separator();
                        ui.horizontal(|ui| {
                            if ui
                                .selectable_label(tab == 0, RichText::new("目录").size(12.0))
                                .clicked()
                            {
                                tab = 0;
                            }
                            if ui
                                .selectable_label(tab == 1, RichText::new("书签").size(12.0))
                                .clicked()
                            {
                                tab = 1;
                            }
                            if ui
                                .selectable_label(tab == 2, RichText::new("笔记").size(12.0))
                                .clicked()
                            {
                                tab = 2;
                            }
                        });
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if tab == 1 {
                                    if marks.is_empty() {
                                        ui.label(
                                            RichText::new("（暂无书签）").size(12.0).weak(),
                                        );
                                    }
                                    for (i, m) in marks.iter().enumerate() {
                                        let label = mark_labels
                                            .get(i)
                                            .cloned()
                                            .unwrap_or_else(|| m.label.clone());
                                        ui.horizontal(|ui| {
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    if ui
                                                        .add(
                                                            egui::Button::new(
                                                                RichText::new("×")
                                                                    .size(12.0)
                                                                    .weak(),
                                                            )
                                                            .small()
                                                            .frame(false),
                                                        )
                                                        .on_hover_text("删除书签")
                                                        .clicked()
                                                    {
                                                        del_mark = Some((m.chapter, m.offset));
                                                    }
                                                    let row_w =
                                                        (ui.available_width() - 2.0).max(40.0);
                                                    let resp = ui
                                                        .allocate_ui_with_layout(
                                                            vec2(row_w, 20.0),
                                                            Layout::left_to_right(Align::Center),
                                                            |ui| {
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        RichText::new(truncate_chars(
                                                                            &label, 26,
                                                                        ))
                                                                        .size(13.0),
                                                                    )
                                                                    .sense(Sense::click())
                                                                    .truncate(),
                                                                )
                                                            },
                                                        )
                                                        .inner;
                                                    if resp.clicked() {
                                                        jump_mark =
                                                            Some((m.chapter, m.offset));
                                                    }
                                                },
                                            );
                                            let _ = i;
                                        });
                                    }
                                } else if tab == 2 {
                                    // 笔记列：左侧章节、右侧附注，点击跳回划线位置。
                                    if notes.is_empty() {
                                        ui.label(
                                            RichText::new("（暂无笔记）").size(12.0).weak(),
                                        );
                                    }
                                    for h in &notes {
                                        let label = ch_titles
                                            .get(h.chapter)
                                            .filter(|t| !t.is_empty())
                                            .cloned()
                                            .unwrap_or_else(|| "未命名章节".to_string());
                                        let note = if h.note.is_empty() {
                                            "—".to_string()
                                        } else {
                                            // 列表是一行摘要，笔记里的换行压成空格。
                                            h.note.replace(['\n', '\r'], " ")
                                        };
                                        ui.horizontal(|ui| {
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(truncate_chars(
                                                                &note, 12,
                                                            ))
                                                            .size(11.0)
                                                            .weak(),
                                                        )
                                                        .truncate(),
                                                    );
                                                    let row_w =
                                                        (ui.available_width() - 2.0).max(40.0);
                                                    let resp = ui
                                                        .allocate_ui_with_layout(
                                                            vec2(row_w, 20.0),
                                                            Layout::left_to_right(Align::Center),
                                                            |ui| {
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        RichText::new(
                                                                            truncate_chars(
                                                                                &label, 18,
                                                                            ),
                                                                        )
                                                                        .size(13.0),
                                                                    )
                                                                    .sense(Sense::click())
                                                                    .truncate(),
                                                                )
                                                            },
                                                        )
                                                        .inner;
                                                    if resp.clicked() {
                                                        jump_note =
                                                            Some((h.chapter, h.start));
                                                    }
                                                },
                                            );
                                        });
                                    }
                                } else if flat.is_empty() {
                                    ui.label(RichText::new("（无目录）").size(12.0).weak());
                                }
                                if tab == 0 {
                                    for row in &flat {
                                    let selected = row.ch == Some(cur);
                                    let mut txt = RichText::new(&row.title).size(13.0);
                                    if selected {
                                        txt = txt.color(acc).strong();
                                    } else if row.depth > 0 {
                                        txt = txt.weak();
                                    }
                                    let indent = row.depth as f32 * 14.0;
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 0.0;
                                        ui.add_space(indent);
                                        let tail = if row.has_kids { 18.0 } else { 0.0 };
                                        let row_w = (ui.available_width() - tail).max(40.0);
                                        let resp = ui
                                            .allocate_ui_with_layout(
                                                vec2(row_w, 20.0),
                                                Layout::left_to_right(Align::Center),
                                                |ui| {
                                                    ui.add(
                                                        egui::Label::new(txt)
                                                            .sense(Sense::click())
                                                            .truncate(),
                                                    )
                                                },
                                            )
                                            .inner;
                                        if resp.clicked() {
                                            jump = row.ch.map(|i| (i, row.anchor.clone()));
                                        }
                                        if row.has_kids {
                                            let (r, resp) = ui.allocate_exact_size(
                                                vec2(18.0, 20.0),
                                                Sense::click(),
                                            );
                                            let c = r.center();
                                            let col = if resp.hovered() {
                                                acc
                                            } else {
                                                ui.visuals().weak_text_color()
                                            };
                                            let pts = if row.open {
                                                vec![
                                                    pos2(c.x - 4.0, c.y - 2.0),
                                                    pos2(c.x + 4.0, c.y - 2.0),
                                                    pos2(c.x, c.y + 3.0),
                                                ]
                                            } else {
                                                vec![
                                                    pos2(c.x - 2.0, c.y - 4.0),
                                                    pos2(c.x + 3.0, c.y),
                                                    pos2(c.x - 2.0, c.y + 4.0),
                                                ]
                                            };
                                            ui.painter().add(egui::Shape::convex_polygon(
                                                pts,
                                                col,
                                                egui::Stroke::NONE,
                                            ));
                                            if resp.clicked() {
                                                toggle = Some(row.key.clone());
                                            }
                                        }
                                    });
                                    }
                                }
                            });
                    });
            });

        egui::Area::new(egui::Id::unique("toc_handle"))
            .order(egui::Order::Tooltip)
            .fixed_pos(pos2(x + w - 3.0, base.top()))
            .show(ctx, |ui| {
                let (r, resp) =
                    ui.allocate_exact_size(vec2(7.0, base.height()), Sense::drag());
                if resp.hovered() || resp.dragged() {
                    ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                    ui.painter().rect_filled(r, 0.0, Color32::from_black_alpha(24));
                }
                if resp.dragged() {
                    self.settings.toc_w =
                        (self.settings.toc_w + resp.drag_delta().x).clamp(200.0, 400.0);
                }
                if resp.drag_stopped() {
                    self.settings.save();
                }
            });

        if tab != self.toc_tab {
            self.toc_tab = tab;
        }
        if let Some((ch, off)) = del_mark {
            let key = self.cur_key.clone();
            self.marks.remove(&key, ch, off);
        }
        if let Some((ch, off)) = jump_mark {
            if let Some(r) = &mut self.reader {
                r.jump_to(ch, off);
                self.canvas_key = None;
            }
            close = true;
        }
        if let Some((ch, off)) = jump_note {
            if let Some(r) = &mut self.reader {
                r.jump_to(ch, off);
                self.canvas_key = None;
            }
            close = true;
        }
        if let Some(key) = toggle {
            if !self.settings.toc_collapsed.remove(&key) {
                self.settings.toc_collapsed.insert(key);
            }
            self.settings.save();
        }
        if let Some((idx, anchor)) = jump {
            if let Some(r) = &mut self.reader {
                r.load_chapter_at(idx, Some(anchor.as_str()));
                self.canvas_key = None;
            }
            close = true;
        }
        if close {
            self.sidebar = false;
        }
    }

    /// 打开图片放大视图（长按图片触发）。小图与行内同口径墨迹化，避免与背景同色。
    fn open_zoom(&mut self, ctx: &egui::Context, src: &str) {
        let bytes = match &self.reader {
            Some(r) => r.book.read_relative(r.chapter, src),
            None => return,
        };
        let t = self.settings.theme();
        // 与正文插图同一条解码路径（同样的墨迹化规则、同样的预乘 Pixmap），
        // 后面缩放时再从这张原图重采样，画质才跟页面上看到的图一致。
        let pm = match bytes.and_then(|b| crate::render::decode_pixmap(&b, Some((t.fg, t.bg)))) {
            Some(v) => v,
            None => return,
        };
        let (w, h) = (pm.width(), pm.height());
        // 默认按物理像素 1:1 显示：一个图像像素正好铺满一颗屏幕物理像素，
        // 既不放大（放大必糊）也不缩小。只有超出屏幕的大图才等比缩到能完整显示。
        let ppp = ctx.pixels_per_point().max(1.0);
        let unit = 1.0 / ppp;
        let view = ctx.content_rect();
        let fit = (w as f32) * unit > view.width() || (h as f32) * unit > view.height();
        self.zoom = Some(Zoom {
            tex: None,
            tex_size: (0, 0),
            src: pm,
            natural: (w, h),
            scale: unit,
            fit,
            offset: egui::Vec2::ZERO,
            ui_until: ctx.input(|i| i.time) + 1.0,
        });
        // 放大视图要独占屏幕：顶栏 / 底栏先收起来，别和弹窗抢同一块区域。
        self.bars_hidden = true;
        self.show_panel = false;
        ctx.request_repaint();
    }

    /// 图片放大视图：滚轮缩放、拖动平移，底部按钮可缩放 / 原尺寸 / 适配窗口。
    fn zoom_overlay(&mut self, ctx: &egui::Context) {
        if self.zoom.is_none() {
            return;
        }
        // 图片查看铺满整屏，不再受阅读页画布范围限制；底部工具条留出一条边。
        let base = ctx.content_rect();
        let view = base;
        let mut pan = egui::Vec2::ZERO;
        let mut next_scale: Option<f32> = None;
        let mut do_fit = false;
        let mut close = false;
        let mut tap_image = false;
        let z = match &mut self.zoom {
            Some(z) => z,
            None => return,
        };
        let (nw, nh) = (z.natural.0.max(1) as f32, z.natural.1.max(1) as f32);
        // 缩放倍率是「逻辑点 / 图像像素」：1/ppp 时与屏幕物理像素 1:1，最清晰。
        let ppp = ctx.pixels_per_point().max(1.0);
        let unit = 1.0 / ppp;
        let max_scale = unit * 8.0;
        let min_scale = unit * 0.05;
        // 适配按整块屏幕算：大图等比缩到正好顶满屏幕，四周不留任何边距。
        // 底部工具条直接叠在图上（平时隐藏），不再为了它牺牲显示面积。
        let fit_area = view;
        if z.fit {
            // 只缩不放：大图按短边等比缩到正好铺满屏幕（受限于其中一条边，
            // 因此不会有任何一边留下缝隙）；小图保持物理像素 1:1 不放大。
            z.scale = (fit_area.width() / nw)
                .min(fit_area.height() / nh)
                .min(unit);
            z.offset = egui::Vec2::ZERO;
        }
        let now = ctx.input(|i| i.time);
        let moved = ctx.input(|i| i.pointer.delta() != egui::Vec2::ZERO);
        if moved {
            z.ui_until = now + 1.0;
        }
        let show_bar = now < z.ui_until;
        if show_bar {
            ctx.request_repaint();
        }
        let hovered = ctx
            .input(|i| i.pointer.hover_pos())
            .map(|p| view.contains(p))
            .unwrap_or(false);
        if hovered {
            let wheel = ctx.input(|i| i.smooth_scroll_delta.y);
            if wheel.abs() > 0.5 {
                next_scale =
                    Some((z.scale * (1.0 + wheel * 0.002)).clamp(min_scale, max_scale));
            }
        }
        let cur_scale = z.scale;
        // 纹理按「当前显示尺寸」用 Lanczos 从原图重采样（与正文插图同一条路径）。
        // 直接把原图交给 GPU 缩小，三重线性会把细节抹平，适配窗口缩下来就发糊。
        let want = (
            ((nw * cur_scale * ppp).round() as u32).clamp(1, z.natural.0.max(1)),
            ((nh * cur_scale * ppp).round() as u32).clamp(1, z.natural.1.max(1)),
        );
        let (tw, th) = z.tex_size;
        // 只在尺寸变化超过一成半时才重采样：连续缩放时每帧重跑 Lanczos 太贵，
        // 而每次都从原图重算，所以即便分成几步也始终清晰，不会越缩越糊。
        let stale = tw == 0
            || th == 0
            || want.0 > (tw as f32 * 1.15) as u32
            || want.1 > (th as f32 * 1.15) as u32
            || want.0 < (tw as f32 * 0.85) as u32
            || want.1 < (th as f32 * 0.85) as u32;
        if stale {
            if let Some(p) = crate::render::resize_pixmap(&z.src, want.0, want.1) {
                let img = egui::ColorImage::from_rgba_premultiplied(
                    [want.0 as usize, want.1 as usize],
                    p.data(),
                );
                z.tex = Some(ctx.load_texture(
                    format!(
                        "zoom_tex_{}",
                        FLIP_TEX_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    ),
                    img,
                    egui::TextureOptions::LINEAR,
                ));
                z.tex_size = want;
            }
        }
        let center = fit_area.center() + z.offset;
        let (rw, rh) = (nw * cur_scale, nh * cur_scale);
        // 贴物理像素网格：1:1 显示时矩形若落在半像素上，双线性采样会在相邻
        // 两个纹素之间取平均，整张图看上去就像被重采样过一样发糊。
        let snap = |v: f32| (v / unit).round() * unit;
        let rect = Rect::from_min_size(
            pos2(snap(center.x - rw * 0.5), snap(center.y - rh * 0.5)),
            vec2(snap(rw), snap(rh)),
        );
        let tex = z.tex.clone();
        egui::Area::new(egui::Id::unique("zoom_overlay"))
            // 用最顶层：顶栏 / 底栏也是 Foreground，同级会压在弹窗上面。
            .order(egui::Order::Tooltip)
            .fixed_pos(base.min)
            .show(ctx, |ui| {
                let (back, bresp) = ui.allocate_exact_size(base.size(), Sense::click_and_drag());
                // 不透明底色：拖动图片时不会透出背后的页面，也就看不到图叠图。
                // 固定用中性深灰（不跟主题纸色走）：纸色接近图片白边时，
                // 图与背景糊成一片，看不出图片边界。
                let back_color = Color32::from_rgb(0x53, 0x53, 0x53);
                ui.painter().rect_filled(back, 0.0, back_color);
                if bresp.dragged() {
                    pan = bresp.drag_delta();
                }
                if bresp.clicked() {
                    if bresp
                        .interact_pointer_pos()
                        .map(|q| rect.contains(q))
                        .unwrap_or(false)
                    {
                        tap_image = true;
                    } else {
                        close = true;
                    }
                }
                let p = ui.painter().with_clip_rect(view.intersect(back));
                if let Some(t) = &tex {
                    p.image(
                        t.id(),
                        rect,
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
                let bar = Rect::from_center_size(
                    pos2(base.center().x, base.bottom() - 26.0),
                    vec2(420.0, 26.0),
                );
                if !show_bar {
                    return;
                }
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(bar)
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        // 步长固定 ±10 个百分点，与右侧读数同一口径；
                        // 倍率步进在低倍率时看不出变化、高倍率时又跨得太远。
                        let step = unit * 0.10;
                        let minus = ui.button("－");
                        // 按钮实际高度（受字号与主题内边距影响，不写死），百分比签按它对齐。
                        let btn_h = minus.rect.height();
                        if minus.clicked() {
                            next_scale = Some((cur_scale - step).max(min_scale));
                        }
                        if ui.button("＋").clicked() {
                            next_scale = Some((cur_scale + step).min(max_scale));
                        }
                        if ui.button("原尺寸").clicked() {
                            // 1:1 指物理像素对齐，不是 100% 逻辑点（否则高 DPI 屏上会被放大而发糊）。
                            next_scale = Some(unit);
                        }
                        if ui.button("适配窗口").clicked() {
                            do_fit = true;
                        }
                        // 百分比：浅灰底签，不是可点区域，所以不套按钮样式（不描边、不响应悬停），
                        // 只把高度对齐到相邻按钮，读数不跳行。
                        // 浮窗背后是图片本身，纯文字压图时浅图看不清白字、深图看不清暗字。
                        let txt = format!("{}%", (cur_scale / unit * 100.0).round() as i32);
                        let font = egui::TextStyle::Body.resolve(ui.style());
                        let fg = Color32::from_rgb(0x26, 0x26, 0x26);
                        let galley = ui.painter().layout_no_wrap(txt, font, fg);
                        let pad = ui.spacing().button_padding;
                        let size = vec2(galley.size().x + pad.x * 2.0, btn_h);
                        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                        ui.painter()
                            .rect_filled(rect, egui::CornerRadius::same(4), Color32::from_rgb(0xDC, 0xDC, 0xDC));
                        ui.painter().galley(
                            pos2(
                                rect.center().x - galley.size().x * 0.5,
                                rect.center().y - galley.size().y * 0.5,
                            ),
                            galley,
                            fg,
                        );
                        if ui.button("关闭").clicked() {
                            close = true;
                        }
                    },
                );
            });
        if let Some(z) = &mut self.zoom {
            if let Some(s) = next_scale {
                z.scale = s;
                z.fit = false;
            }
            if do_fit {
                z.fit = true;
            }
            if pan != egui::Vec2::ZERO {
                z.offset += pan;
                z.fit = false;
            }
            if tap_image {
                z.ui_until = ctx.input(|i| i.time) + 1.0;
            }
        }
        if close {
            self.zoom = None;
        }
    }

    /// 手势添加 / 取消书签时的浮动提示：从顶部下落淡入，停留后淡出。
    fn mark_toast(&mut self, ctx: &egui::Context, th: theme::Theme) {
        let (added, t0) = match self.mark_anim {
            Some(v) => v,
            None => return,
        };
        let now = ctx.input(|i| i.time);
        let k = ((now - t0) / MARK_SECS) as f32;
        if k >= 1.0 {
            self.mark_anim = None;
            return;
        }
        let base = match self.canvas_rect {
            Some(r) => r,
            None => return,
        };
        let a_in = (k / 0.12).min(1.0);
        let a_out = ((1.0 - k) / 0.3).min(1.0);
        let alpha = (255.0 * a_in.min(a_out)) as u8;
        let drop = (1.0 - a_in) * -14.0;
        let bg = th.bg;
        let fg = th.fg;
        let fill = Color32::from_rgba_unmultiplied(fg[0], fg[1], fg[2], alpha);
        let txt_col = Color32::from_rgba_unmultiplied(bg[0], bg[1], bg[2], alpha);
        let label = if added { "已添加书签" } else { "已取消书签" };
        let font = egui::FontId::proportional(13.0);
        let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("mark_toast"));
        let p = ctx.layer_painter(layer);
        let galley = p.layout_no_wrap(label.to_string(), font, txt_col);
        let pad = vec2(14.0, 7.0);
        let size = galley.size() + pad * 2.0;
        let c = pos2(base.center().x, base.top() + 30.0 + drop);
        let rect = Rect::from_center_size(c, size);
        p.rect_filled(rect, size.y * 0.5, fill);
        p.galley(rect.min + pad, galley, Color32::WHITE);
        ctx.request_repaint();
    }

    /// 复制等操作的浮动提示：画布下方浮起淡入，停留后自动淡出（无需点击确认）。
    fn copy_toast(&mut self, ctx: &egui::Context, th: theme::Theme) {
        let base = match self.canvas_rect {
            Some(r) => r,
            None => return,
        };
        self.toast_draw(ctx, th, base);
    }

    fn toast_draw(&mut self, ctx: &egui::Context, th: theme::Theme, base: Rect) {
        let (msg, t0) = match &self.toast {
            Some(v) => (v.0.clone(), v.1),
            None => return,
        };
        let now = ctx.input(|i| i.time);
        let k = ((now - t0) / TOAST_SECS) as f32;
        if k >= 1.0 {
            self.toast = None;
            return;
        }
        let a_in = (k / 0.12).min(1.0);
        let a_out = ((1.0 - k) / 0.25).min(1.0);
        let alpha = (255.0 * a_in.min(a_out)) as u8;
        let rise = (1.0 - a_in) * 10.0;
        let bg = th.bg;
        let fg = th.fg;
        let fill = Color32::from_rgba_unmultiplied(fg[0], fg[1], fg[2], alpha);
        let txt_col = Color32::from_rgba_unmultiplied(bg[0], bg[1], bg[2], alpha);
        let font = egui::FontId::proportional(13.0);
        let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("copy_toast"));
        let p = ctx.layer_painter(layer);
        let galley = p.layout_no_wrap(msg, font, txt_col);
        let pad = vec2(16.0, 8.0);
        let size = galley.size() + pad * 2.0;
        let c = pos2(base.center().x, base.bottom() - 72.0 + rise);
        let rect = Rect::from_center_size(c, size);
        p.rect_filled(rect, size.y * 0.5, fill);
        p.galley(rect.min + pad, galley, Color32::WHITE);
        ctx.request_repaint();
    }

    /// 主题缩略图纹理（设置面板色卡用）：有底图的用底图，纯色主题用 1x1 色块。
    fn theme_thumb(
        &mut self,
        ctx: &egui::Context,
        night: bool,
        idx: usize,
    ) -> Option<egui::TextureHandle> {
        let slot = idx + if night { 16 } else { 0 };
        if self.theme_tex.len() <= slot {
            self.theme_tex.resize(slot + 1, None);
        }
        if let Some(t) = &self.theme_tex[slot] {
            return Some(t.clone());
        }
        let th = if night {
            theme::night(idx as u8)
        } else {
            theme::get(idx as u8)
        };
        let img = match th.bg_img {
            Some(bg) => {
                let (data, w, h) = crate::render::decode_rgba(bg.bytes)?;
                egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &data)
            }
            None => egui::ColorImage::from_rgba_unmultiplied(
                [1, 1],
                &[th.bg[0], th.bg[1], th.bg[2], 255],
            ),
        };
        let tex = ctx.load_texture(
            format!("theme_thumb_{slot}"),
            img,
            egui::TextureOptions::LINEAR,
        );
        self.theme_tex[slot] = Some(tex.clone());
        Some(tex)
    }

    fn drag_overlay(&mut self, ctx: &egui::Context) {
        if !self.drag_hover {
            return;
        }
        let rect = ctx.content_rect();
        egui::Area::new(egui::Id::unique("drag_overlay"))
            .order(egui::Order::Tooltip)
            .fixed_pos(rect.min)
            .show(ctx, |ui| {
                let (r, _) = ui.allocate_exact_size(rect.size(), Sense::hover());
                let p = ui.painter();
                p.rect_filled(r, 0.0, Color32::from_black_alpha(70));
                p.rect_stroke(
                    r.shrink(2.0),
                    6.0,
                    egui::Stroke::new(3.0, Color32::from_rgb(0, 120, 212)),
                    egui::StrokeKind::Inside,
                );
                p.text(
                    r.center(),
                    egui::Align2::CENTER_CENTER,
                    "松开以打开 EPUB",
                    egui::FontId::proportional(22.0),
                    Color32::WHITE,
                );
            });
    }

    fn canvas_paint(&mut self, ui: &mut egui::Ui, rect: Rect) {
        self.canvas_rect = Some(rect);
        let w = rect.width().max(1.0);
        let h = rect.height().max(1.0);
        let th = self.th();
        // egui 的 zoom_factor 会把点坐标整体缩小；画布按「缩放后的点」×缩放
        // 还原排版宽度，并用真实像素比渲染，正文大小与页面宽度才不受 UI 缩放影响。
        let z = self.ui_zoom();
        let ppp = ui.ctx().pixels_per_point() / z;

        let t_block0 = std::time::Instant::now();
        let (pm, key, reuse, miss_gen) = {
            let ch = self.reader.as_ref().map(|r| r.chapter).unwrap_or(0);
            let mut hl = self.notes.ranges(&self.cur_key, ch);
            // 笔记弹窗打开时把待保存的划线也画出来：调颜色/样式能即时看到效果。
            // 选区压住已有划线时画的是**回退之后**的范围（与落盘口径一致），
            // 但选区本身不收窄——用户看到的选区还是自己拉的那一段（选区还用来复制）。
            if let Some(n) = &self.note_edit {
                // 点划线编辑时区间被拖到了别处：旧位置不再画出来，提交时它会被挪过去。
                let seed = if n.carried { n.seed.as_ref() } else { None };
                hl.retain(|&(a, b, _, _, _)| {
                    !(a == n.a && b == n.b) && !seed.is_some_and(|s| s.0 == a && s.1 == b)
                });
                if let Some((pa, pb)) = self.preview_span(ch, n) {
                    hl.push((pa, pb, n.color, n.style, !n.text.is_empty()));
                }
            }
            let scale = ppp;
            // 先把视口与缓存键定下来，再放开 reader 的借用：下面的缓存命中要改
            // `page_cache`（命中会把条目挪到队尾），得独占整个 self。
            let key = match self.reader.as_mut() {
                Some(r) => {
                    r.set_viewport(w * z, h * z);
                    canvas_key(r, self.settings.theme_key(), &hl, scale)
                }
                None => return,
            };
            // 缺图的那一版画布还留着，但后台已经交过新图（代数变了）：重画一次补图。
            let stale = match self.canvas_missing {
                Some(g) => self.renderer.as_ref().map(|r| r.img_gen()) != Some(g),
                None => false,
            };
            if self.canvas.is_some() && self.canvas_key == Some(key) && !stale {
                (None, key, None, self.canvas_missing)
            } else if let Some(tex) = self.cached_page(key) {
                // 预渲染缓存里正好有这一页：直接拿来当画布，整页重绘省了。
                // 缓存条目保留（命中已挪到队尾）：翻回去时还要用，不能摘掉。
                (None, key, Some(tex), None)
            } else if self.canvas.is_some()
                && self.typo_at > 0.0
                && ui.ctx().input(|i| i.time) - self.typo_at < TYPO_DEFER
            {
                // 排版刚改过：这一版整页绘制实测 60~90ms，在 UI 线程上做一次就掉
                // 四五帧，拖动滑条时每帧都做会卡成幻灯片。先沿用上一张纹理，
                // 新排版的页由后台线程画好放进缓存，下一帧从这里命中替换。
                // `TYPO_DEFER` 之后还没成品（后台画崩 / 线程不在）才同步兜底画一次。
                (None, key, None, self.canvas_missing)
            } else {
                let reader = match self.reader.as_mut() {
                    Some(r) => r,
                    None => return,
                };
                let renderer = match &mut self.renderer {
                    Some(r) => r,
                    None => return,
                };
                let fr = Frame {
                    layout: &reader.layout,
                    view: &reader.view,
                    theme: th,
                    width: (w * z).round().max(1.0) as u32,
                    height: (h * z).round().max(1.0) as u32,
                    scroll: reader.scroll,
                    selection: reader.sel,
                    page: reader.page_range(),
                    scale,
                    highlights: &hl,
                };
                let book = &reader.book;
                let ch = reader.chapter;
                // 插图也走后台解码：整页插图同步解码要几百毫秒，翻到这类页时
                // 会明显卡一下。缺图就先按无图把这一页画出来，图好了再补画一次。
                let gen = renderer.img_gen();
                renderer.async_imgs = true;
                let pm = renderer.render(&fr, &|src| book.read_relative(ch, src));
                renderer.async_imgs = false;
                let miss = renderer.take_img_missed().then_some(gen);
                (Some(pm), key, None, miss)
            }
        };

        if let Some(tex) = reuse {
            self.canvas = Some(tex);
            self.canvas_key = Some(key);
            self.canvas_missing = miss_gen;
        } else if let Some(pm) = pm {
            let t_conv = std::time::Instant::now();
            let img = egui::ColorImage::from_rgba_premultiplied(
                [pm.width() as usize, pm.height() as usize],
                pm.data(),
            );
            let conv = t_conv.elapsed();
            // 画布纹理可能已经被「翻页回存」放进了缓存：这时绝不能再原地覆盖它，
            // 否则缓存里那一页会变成新页的内容，来回翻就会看到同一页。
            let shared = self.canvas.as_ref().is_some_and(|t| {
                self.page_cache.iter().any(|(_, c)| c.id() == t.id())
            });
            if shared {
                self.canvas = Some(ui.ctx().load_texture(
                    format!(
                        "canvas_{}",
                        FLIP_TEX_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    ),
                    img,
                    egui::TextureOptions::LINEAR,
                ));
            } else {
                match &mut self.canvas {
                    Some(tex) => tex.set(img, egui::TextureOptions::LINEAR),
                    None => {
                        self.canvas =
                            Some(ui.ctx().load_texture("canvas", img, egui::TextureOptions::LINEAR))
                    }
                }
            }
            if std::env::var_os("SUMIRE_TRACE").is_some() {
                let up = t_conv.elapsed() - conv;
                if up.as_millis() >= 8 || conv.as_millis() >= 4 {
                    eprintln!(
                        "canvas tex: conv={:.1} upload={:.1}ms shared={}",
                        conv.as_secs_f64() * 1000.0,
                        up.as_secs_f64() * 1000.0,
                        shared
                    );
                }
            }
            self.canvas_key = Some(key);
            self.canvas_missing = miss_gen;
        }
        if std::env::var_os("SUMIRE_TRACE").is_some() {
            let a = t_block0.elapsed();
            if a.as_millis() >= 8 {
                eprintln!(
                    "canvas: render+tex={:.1}ms",
                    a.as_secs_f64() * 1000.0
                );
            }
        }
        // 这一页还有插图在后台解码：解码期间每帧重画一次（画布本身不重绘，
        // 只是让主循环继续跑，好把交付的图收进来），图落地后自动停下。
        if self.canvas_missing.is_some()
            && self.renderer.as_ref().is_some_and(|r| r.img_busy())
        {
            ui.ctx().request_repaint();
        }

        // 跟手翻页需要邻页纹理：手势开始时渲染一次并缓存在 Flip 里。
        if self.flip.as_ref().is_some_and(|f| f.tex.is_none()) {
            self.ensure_flip_tex(ui.ctx(), (w * z).round().max(1.0), (h * z).round().max(1.0), ppp);
        } else if self
            .flip
            .as_ref()
            .is_some_and(|f| f.alt.is_none() && f.target.is_none())
        {
            // 反方向邻页的成品晚一两帧才回来：每帧补试一次，换向时纹理已经在手。
            self.retry_flip_alt(ppp);
        }

        let mut closing = false;
        let mut flip_turn: Option<(i8, usize, Option<usize>)> = None;
        if let Some(tex) = &self.canvas {
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            // 纹理和屏幕像素对齐：整页纹理是按「点 × 缩放 × 像素比」渲染出来的，
            // 显示矩形只要落在半像素上，双线性采样就会把相邻两个纹素各取一半，
            // 整页正文一起发虚（拖动时尤其明显）。这里按纹理像素尺寸反算显示矩形，
            // 并贴到物理像素网格：一个纹素正好铺满一颗物理像素，字才是锐的。
            let unit = 1.0 / ui.ctx().pixels_per_point().max(1.0);
            let snap = |v: f32| (v / unit).round() * unit;
            let tsz = tex.resolution();
            let tw_pt = tsz[0] as f32 * unit;
            let th_pt = tsz[1] as f32 * unit;
            // 缓存里的旧纹理尺寸可能和当前画布对不上（改过侧栏宽度、缩放刚变）：
            // 对得上（差不到一像素）就按纹理尺寸贴，否则退回拉伸到画布矩形。
            let fit = (tw_pt - w).abs() < 1.0 && (th_pt - h).abs() < 1.0;
            let prect = Rect::from_min_size(
                pos2(snap(rect.left()), snap(rect.top())),
                if fit { vec2(tw_pt, th_pt) } else { vec2(w, h) },
            );
            let now = ui.input(|i| i.time);
            let mut dx = 0.0f32;
            let mut dy = 0.0f32;
            let mut tint = Color32::WHITE;
            // 竖向橡皮筋：画布跟随手指做阻尼位移，松手后回弹归零。
            let mut voff = 0.0f32;
            if let Some(d) = self.v_drag {
                voff = rubber(d);
            }
            if let Some((from, t0)) = self.v_anim {
                let k = ((now - t0) / 0.28) as f32;
                if k >= 1.0 {
                    self.v_anim = None;
                } else {
                    let e = 1.0 - (1.0 - k).powi(3);
                    voff = rubber(from) * (1.0 - e);
                    ui.ctx().request_repaint();
                }
            }
            if voff != 0.0 {
                ui.ctx().request_repaint();
            }
            // 跟手翻页：松手后把位移补完（翻页）或回弹归零。
            let mut flip_now: Option<(i8, f32)> = None;
            let mut flip_reset = false;
            if let Some(f) = &mut self.flip {
                if let Some((from, t0, target, secs)) = f.release {
                    // 时长按剩余距离缩短：拖到九成再松手，补完那一下几乎立刻到位。
                    let k = ((now - t0) / secs.max(0.01)) as f32;
                    if k >= 1.0 {
                        f.dx = target;
                        if target != 0.0 {
                            flip_turn = Some((f.dir, f.from, f.target));
                        } else {
                            flip_reset = true;
                        }
                    } else {
                        let e = 1.0 - (1.0 - k).powi(3);
                        f.dx = from + (target - from) * e;
                        ui.ctx().request_repaint();
                    }
                }
                flip_now = Some((f.dir, f.dx));
            }
            if flip_reset {
                self.flip = None;
                flip_now = None;
            }
            let mut curl: Option<(f32, f32)> = None;
            if flip_now.is_none() {
                if let Some((from, t0)) = self.anim {
                    let k = ((now - t0) / ANIM_SECS) as f32;
                    if k >= 1.0 {
                        self.anim = None;
                    } else {
                        let e = 1.0 - (1.0 - k).powi(3);
                        // 仿真样式：新页直接落位，用卷边阴影扫过整页；滑动样式走平移。
                        if self.settings.anim == 1 {
                            curl = Some((from.signum(), e));
                        } else {
                            dx = from * (1.0 - e);
                        }
                        ui.ctx().request_repaint();
                    }
                }
            }
            if let Some(t0) = self.exit_anim {
                let k = ((now - t0) / EXIT_SECS) as f32;
                if k >= 1.0 {
                    closing = true;
                } else {
                    let e = k * k;
                    dy = self.exit_from + (-h - self.exit_from) * e;
                    let a = (255.0 * (1.0 - e * 0.5)) as u8;
                    tint = Color32::from_white_alpha(a);
                    ui.ctx().request_repaint();
                }
            }
            if let Some((dir, fx)) = flip_now {
                // 传贴好物理像素网格、且按纹理尺寸反算的矩形：翻页时整页是平移，
                // 只要纹理与屏幕 1:1，光栅化就能整行拷纹素（或恒定权重采样）。
                // 传 `rect` 会让纹理被缩放几个像素，整页退化成逐像素双线性采样。
                self.paint_flip(ui, prect, dir, fx, uv, tint);
            } else {
                // 上下过伸时露出的底衬：日间、夜间统一用同一个深灰，纸面挪开时
                // 一眼看得出是「背景」；跟随纸色的话日间是纸色叠纸色，过伸看不出来。
                if voff != 0.0 {
                    ui.painter()
                        .with_clip_rect(rect.intersect(ui.clip_rect()))
                        .rect_filled(rect, 0.0, OVER_BG);
                }
                // 位移同样贴到物理像素网格：半像素的平移会让整页采样落在两个纹素中间。
                ui.painter()
                    .with_clip_rect(prect.intersect(ui.clip_rect()))
                    .image(
                        tex.id(),
                        prect.translate(vec2(snap(dx), snap(dy + voff))),
                        uv,
                        tint,
                    );
            }
            // 仿真翻页（跨章兜底）：竖折痕从翻页方向扫过整页，和跟手翻页同一套卷边观感。
            if let Some((dir, e)) = curl {
                let d: i8 = if dir > 0.0 { 1 } else { -1 };
                let band_w = (prect.width() * 0.11).max(10.0);
                let fold = fold_x(prect, d, e);
                let (top, bot) = (prect.top(), prect.bottom());
                let cp = ui.painter().with_clip_rect(prect.intersect(ui.clip_rect()));
                // 竖折痕下折痕位置不随 y 变，整条阴影带就是一块四边形。
                let mut mesh = egui::Mesh::default();
                mesh.colored_vertex(pos2(fold, top), Color32::from_black_alpha(150));
                mesh.colored_vertex(
                    pos2(fold + d as f32 * band_w, top),
                    Color32::from_black_alpha(0),
                );
                mesh.colored_vertex(pos2(fold, bot), Color32::from_black_alpha(150));
                mesh.colored_vertex(
                    pos2(fold + d as f32 * band_w, bot),
                    Color32::from_black_alpha(0),
                );
                mesh.indices.extend_from_slice(&[0, 1, 2, 1, 3, 2]);
                cp.add(egui::Shape::mesh(mesh));
                cp.add(egui::Shape::line(
                    vec![pos2(fold, top), pos2(fold, bot)],
                    egui::Stroke::new(1.4, Color32::from_white_alpha(90)),
                ));
            }
            // 亮度：整屏叠一层黑色，把画面压到设置里的亮度。
            // 系统亮度按钮开着时 effective_bright 返回 1.0（不叠层），跟随屏幕亮度。
            let br = self.settings.effective_bright();
            if br < 0.999 {
                ui.painter()
                    .with_clip_rect(rect.intersect(ui.clip_rect()))
                    .rect_filled(
                        rect,
                        0.0,
                        Color32::from_black_alpha(((1.0 - br) * 220.0) as u8),
                    );
            }
            // 过伸提示：下拉显示「添加/取消书签」、上拉显示「返回书架」，
            // 文字随位移淡入，让用户清楚当前在往上还是往下操作。
            if voff.abs() > 4.0 {
                // 提示文字画在过伸底衬上，按底衬亮度取色，夜间才不会糊成一片。
                let fg = ink_on(OVER_BG, Color32::from_rgb(th.fg[0], th.fg[1], th.fg[2]));
                let k = ((voff.abs() - 6.0) / 50.0).clamp(0.0, 1.0);
                let fg = fg.gamma_multiply(k);
                let marked = self
                    .reader
                    .as_ref()
                    .map(|r| r.page_marked(self.marks.list(&self.cur_key)))
                    .unwrap_or(false);
                let (label, up) = if voff > 0.0 {
                    if marked {
                        ("↓  取消书签", false)
                    } else {
                        ("↓  添加书签", false)
                    }
                } else {
                    ("↑  返回书架", true)
                };
                let band_h = voff.abs().min(h * 0.25);
                let cy = if up {
                    rect.bottom() - band_h * 0.5
                } else {
                    rect.top() + band_h * 0.5
                };
                ui.painter().text(
                    pos2(rect.center().x, cy),
                    egui::Align2::CENTER_CENTER,
                    label,
                    egui::FontId::proportional(15.0),
                    fg,
                );
            }
        }
        if closing {
            self.close_book();
            ui.ctx().request_repaint();
            return;
        }
        // 跟手翻页补完：这一帧已经把邻页画满整屏，直接切到新页。
        if let Some((dir, from, target)) = flip_turn {
            self.flip = None;
            self.finish_flip(dir > 0, from, target);
            ui.ctx().request_repaint();
        }
    }

    /// 跟手翻页完成后落位到新页（不再叠加滑入动画）。
    fn finish_flip(&mut self, next: bool, from: usize, target: Option<usize>) {
        let mut ok = false;
        if let Some(r) = self.reader.as_mut() {
            // 起手页已经被别的操作换掉了（滚轮 / 快捷键），就不再重复翻页。
            if r.page == from {
                if let Some(tc) = target {
                    // 跳章：直接落到目标章首页（版面用预载版本，切章不重排）。
                    r.jump_to(tc, 0);
                    ok = true;
                } else {
                    ok = if next { r.go_next() } else { r.go_prev() };
                }
            }
        }
        if ok {
            // 落位已经发生在翻页之后，这里不能再提交（会写到新章）；浮窗的写回
            // 由 turn_page / jump_chapter 在翻页之前做掉。
            self.note_edit = None;
            self.note_pos = None;
            self.note_peek = None;
            self.aside_pop = None;
            // 起手页纹理就是当前画布，存回缓存，回翻时直接复用。
            self.stash_canvas();
        }
        self.anim = None;
        self.v_drag = None;
        self.canvas_key = None;
    }

    /// 上一次翻页手势还没补完就落位：已过阈值直接切页，否则丢弃。
    fn flush_flip(&mut self) {
        let f = match self.flip.take() {
            Some(f) => f,
            None => return,
        };
        let w = self.canvas_rect.map(|r| r.width()).unwrap_or(400.0);
        let commit = match f.release {
            Some((_, _, target, _)) => target != 0.0,
            None => f.dx.abs() > w * FLIP_COMMIT,
        };
        if !commit {
            return;
        }
        let mut ok = false;
        if let Some(r) = self.reader.as_mut() {
            if r.page == f.from {
                if let Some(tc) = f.target {
                    r.jump_to(tc, 0);
                    ok = true;
                } else {
                    ok = if f.dir > 0 { r.go_next() } else { r.go_prev() };
                }
            }
        }
        if ok {
            // 落位已经发生在翻页之后，这里不能再提交（会写到新章）；浮窗的写回
            // 由 turn_page / jump_chapter 在翻页之前做掉。
            self.note_edit = None;
            self.note_pos = None;
            self.note_peek = None;
            self.aside_pop = None;
            // 落位前的这一页就是画布纹理，存回缓存，回翻直接复用。
            self.stash_canvas();
        }
        self.canvas_key = None;
    }

    fn canvas_input(&mut self, ui: &egui::Ui, resp: &egui::Response, _rect: Rect) {
        if self.zoom.is_some() || self.exit_anim.is_some() {
            self.zoom_press = None;
            return;
        }
        // 菜单（含设置面板）显示时正文完全只读：不选字、不翻页、不点注标，
        // 只由上面的遮罩把菜单收起来。
        if !self.bars_hidden {
            self.zoom_press = None;
            self.v_drag = None;
            self.drag_last = None;
            self.sel_handle = None;
            self.sel_fixed = None;
            // 清掉残留的按压与一次性标记，否则下次点画布会被当成上一轮手势。
            self.long_sel = false;
            self.drag_axis = None;
            self.note_closed = false;
            if let Some(r) = &mut self.reader {
                r.press = None;
            }
            return;
        }
        // 设置 / 搜索窗口开着：正文不接手任何新的按压，窗口自己的滑条 / 输入框
        // 才有反应。正在进行的正文拖动（按压起手在正文上）不受影响。
        if self.show_settings || self.show_search {
            // 唯一的例外是「点窗口外的正文」：只用来收起设置弹窗，
            // 不选字、不翻页，免得弹窗关不掉。
            if self.show_settings && resp.clicked() {
                self.show_settings = false;
                if let Some(r) = &mut self.reader {
                    r.press = None;
                }
                return;
            }
            let busy = self.reader.as_ref().is_some_and(|r| r.press.is_some())
                || self.flip.is_some()
                || self.sel_handle.is_some()
                || self.v_drag.is_some();
            if !busy {
                self.zoom_press = None;
                self.long_sel = false;
                self.note_closed = false;
                self.drag_last = None;
                self.sel_handle = None;
                self.sel_fixed = None;
                self.v_drag = None;
                self.v_anim = None;
                if let Some(r) = &mut self.reader {
                    r.press = None;
                }
                return;
            }
        }
        // 指针坐标（点）换算到排版坐标：排版宽度按 UI 缩放放大过，需同倍换算。
        let z = self.ui_zoom();
        // 选区手柄拖动优先于一切画布手势（触屏上靠手柄微调选区）。
        // 必须放在「刚关掉浮窗」那层判断之前：否则上一帧浮窗因为别处的一次按压
        // 关掉后，这一帧按在手柄上会被 note_closed 直接吞掉，手柄就拖不动了。
        if self.handle_drag(ui, resp, z) {
            return;
        }
        // 刚因点击空白处关掉笔记浮窗：这次按压/松手只用来关浮窗，不翻页、不选字。
        if self.note_closed {
            if !ui.input(|i| i.pointer.any_down()) {
                self.note_closed = false;
            }
            if let Some(r) = &mut self.reader {
                r.press = None;
            }
            return;
        }
        if resp.secondary_clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let local = (p - resp.rect.min) * z;
                // 右键菜单打开前先把浮窗里未保存的附注落盘，避免丢失。
                self.commit_note();
                if let Some(r) = &mut self.reader {
                    if r.sel.is_none() {
                        r.select_word_at(local.x, local.y);
                    }
                }
                self.menu = Some(p);
            }
            return;
        }

        // 长按图片 0.45s 打开放大视图（按住不动才算，移动即取消）。
        let now = ui.input(|i| i.time);
        // 按住期间指针不动就没有输入事件，egui 不会出新帧；
        // 主动请求续帧，长按计时（文字选词 / 图片放大）才能按时触发。
        let down_now = ui.input(|i| i.pointer.any_down());
        if down_now || self.zoom_press.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(30));
        }
        if let Some(p) = resp.interact_pointer_pos() {
            let local = (p - resp.rect.min) * z;
            if down_now && resp.contains_pointer() {
                // 手指一移动、或者已经开始翻页手势，就立刻作废长按图片：
                // 否则在图片页上横向拖页时，按住的这 0.45 秒一到照样弹出放大视图。
                let still = self
                    .reader
                    .as_ref()
                    .and_then(|r| r.press)
                    .map(|pr| !pr.moved)
                    .unwrap_or(false);
                if !still || self.flip.is_some() || self.v_drag.is_some() || self.sel_handle.is_some()
                {
                    self.zoom_press = None;
                }
                if self.zoom_press.is_none() {
                    let hit = self
                        .reader
                        .as_ref()
                        .and_then(|r| r.image_at(local.x, local.y));
                    if let (Some(src), true) = (hit, still) {
                        self.zoom_press = Some((src, now));
                    }
                }
                if let Some((src, t0)) = self.zoom_press.clone() {
                    if now - t0 >= 0.45 {
                        let ctx = ui.ctx().clone();
                        self.open_zoom(&ctx, &src);
                        self.zoom_press = None;
                        if let Some(r) = &mut self.reader {
                            r.press = None;
                        }
                    }
                }
                ui.ctx().request_repaint();
            } else {
                self.zoom_press = None;
            }
        } else {
            self.zoom_press = None;
        }
        if self.zoom.is_some() {
            return;
        }

        // 上一帧遗留的按压（长按无位移后松手，egui 既不算点击也不算拖动）直接丢弃，
        // 否则下一次点击会因为 press 仍在而不再记录起点。
        if !resp.clicked() && !resp.drag_stopped() {
            if let Some(r) = &mut self.reader {
                if r.press.is_some() && !ui.input(|i| i.pointer.any_down()) {
                    r.press = None;
                }
            }
        }

        // 滚轮：先算位移，再决定是「收起笔记浮窗」还是翻页（浮窗开着时滚轮不翻页）。
        let wheel_dy = if resp.hovered() {
            let (lines, points) = ui.input(|i| {
                let mut l = 0.0f32;
                let mut p = 0.0f32;
                for e in &i.events {
                    if let egui::Event::MouseWheel { unit, delta, .. } = e {
                        match unit {
                            egui::MouseWheelUnit::Line => l += delta.y,
                            egui::MouseWheelUnit::Point => p += delta.y,
                            egui::MouseWheelUnit::Page => l += delta.y * 3.0,
                        }
                    }
                }
                (l, p)
            });
            let smooth = ui.input(|i| i.smooth_scroll_delta.y);
            let line_h = self
                .reader
                .as_ref()
                .and_then(|r| r.layout.lines.first().map(|l| l.height))
                .unwrap_or(20.0)
                .max(8.0);
            if lines != 0.0 {
                lines * 3.0 * line_h
            } else if points != 0.0 {
                points
            } else {
                smooth
            }
        } else {
            0.0
        };
        let mut wheel_consumed = false;
        if wheel_dy.abs() > 0.5 {
            if self.note_edit.is_some() {
                // 正在编辑划线笔记：滚轮不翻页，只把浮窗收起（自动保存）。
                self.commit_note();
                wheel_consumed = true;
            }
            self.canvas_key = None;
        }

        // 滚轮翻页同样走翻页动画（跟手翻页的松手补完那一套）。
        if !wheel_consumed && wheel_dy.abs() > 24.0 {
            let t = ui.input(|i| i.time);
            self.turn_page(wheel_dy < 0.0, t);
        }

        let pos = match resp.interact_pointer_pos() {
            Some(p) => p,
            None => {
                let fallback = ui.input(|i| i.pointer.latest_pos());
                match fallback {
                    Some(p)
                        if resp.drag_stopped()
                            || resp.is_pointer_button_down_on()
                            || down_now =>
                    {
                        p
                    }
                    _ => return,
                }
            }
        };
        let local = (pos - resp.rect.min) * z;
        let t = ui.input(|i| i.time);
        let (down, press_origin) = ui.input(|i| (i.pointer.any_down(), i.pointer.press_origin()));
        // 长按 / 轻点的计时起点用「本帧时间」而不是 press_start_time：
        // 渲染邻页或解码插图时会出现几十上百毫秒的帧，press_start_time 记的是
        // 真实按下时刻，等这一帧回来时已经「按了 0.5 秒」，于是一次正常的点按
        // 被直接判成长按（连点时最明显，手指刚落下就弹出了划线浮窗）。
        // 从观察到按压的这一帧开始计时，快点的判定才稳。

        // 按压起点在画布上（而不是工具栏/侧栏等浮层）才建立按压记录：
        // 浮层在画布之上，按压它们时画布不是命中目标。
        let started_here = down
            && press_origin.is_some_and(|o| resp.rect.contains(o))
            && (resp.is_pointer_button_down_on() || resp.contains_pointer());
        if started_here && self.reader.as_ref().is_some_and(|r| r.press.is_none()) {
            let o = press_origin.unwrap_or(pos);
            let (ox, oy) = ((o.x - resp.rect.min.x) * z, (o.y - resp.rect.min.y) * z);
            let keep_anchor = self.note_edit.is_some();
            self.menu = None;
            self.zoom_press = None;
            self.v_drag = None;
            self.v_anim = None;
            // 新手势从「方向未定」开始，由第一次明确占优的位移决定是横还是竖。
            self.drag_axis = None;
            // 上一次翻页动画还没补完就再次按下：先按阈值落位（越过阈值的照常翻页），
            // 不要直接丢弃，否则连着快划两次会丢掉一次翻页。
            self.flush_flip();
            self.long_sel = false;
            if let Some(r) = self.reader.as_mut() {
                if keep_anchor {
                    // 笔记浮窗开着：按下继续拖选（保留锚点与区间），
                    // 不当作新手势，也就不会翻页或把浮窗关掉。
                    r.begin_press_select(ox, oy, t);
                } else {
                    r.begin_press(ox, oy, t);
                }
            }
        }

        // 长按笔记标识：标识本身很小，一两个字的极短划线又几乎整条被标识盖住，
        // 轻点只够弹出只读浮窗、想改内容时经常点不进编辑浮窗，所以标识也认长按。
        // 计时口径与 `tick_long_press` 完全一致，但命中范围是标识本身——标识挂在
        // 行间空白里，不一定压着文字，`tick_long_press` 那套「必须落在实字上」的
        // 判定在这里命中不到。
        let badge = if down && self.zoom_press.is_none() {
            self.reader.as_ref().and_then(|r| {
                let p = r.press.as_ref().filter(|p| !p.long && !p.moved)?;
                if t - p.t < reader::LONG_SECS {
                    return None;
                }
                note_dots_at(self.notes.list(&self.cur_key), r, p.x, p.y).map(|(a, b)| (a, b, p.x, p.y))
            })
        } else {
            None
        };

        // 长按判定只看原始指针状态：按住不动时 egui 不产生输入事件，
        // 响应上的 pressed/dragged 标记也可能中途失效，不能作为依据。
        let reader = match &mut self.reader {
            Some(r) => r,
            None => return,
        };
        if down && self.zoom_press.is_none() {
            if let Some((a, b, px, py)) = badge {
                let pos = pos2(
                    resp.rect.min.x + px / z,
                    resp.rect.min.y + py / z,
                );
                // 记成「已进入长按」：松手那次点按不再翻页、也不再选字。
                if let Some(p) = reader.press.as_mut() {
                    p.long = true;
                }
                // 区间就是这条划线本身；继续拖动时从它的起点往两边微调。
                reader.anchor = Some(a);
                reader.sel = Some((a, b));
                self.menu = None;
                self.long_sel = true;
                self.canvas_key = None;
                // 进入选择模式后不再保留手势位移，避免画布停在偏移位置。
                self.v_drag = None;
                self.v_anim = None;
                self.flip = None;
                let ch = reader.chapter;
                // 只读便签让位给编辑浮窗。
                self.note_peek = None;
                // 打开这条划线自己的笔记（原样带出，允许改空）。
                let old = self
                    .notes
                    .list(&self.cur_key)
                    .iter()
                    .find(|h| h.chapter == ch && h.start == a && h.end == b)
                    .map(|h| (h.note.clone(), h.color, h.style));
                if let Some((note, color, style)) = old {
                    self.note_edit = Some(NoteEdit {
                        a,
                        b,
                        text: note,
                        color,
                        style,
                        seed: Some((a, b)),
                        carried: true,
                    });
                    self.note_pos = Some(pos);
                }
            } else if let Some((x, y)) = reader.tick_long_press(t) {
                let pos = pos2(
                    resp.rect.min.x + x / z,
                    resp.rect.min.y + y / z,
                );
                self.menu = None;
                self.long_sel = true;
                self.canvas_key = None;
                // 进入选择模式后不再保留手势位移，避免画布停在偏移位置。
                self.v_drag = None;
                self.v_anim = None;
                self.flip = None;
                // 长按已自动选中整段：直接弹出划线笔记浮窗（可再拖手柄微调）。
                if let Some((a, b)) = reader.sel {
                    let ch = reader.chapter;
                    // 长按是要新划一条线：自动选中的整段原样保留，附注从空白开始写。
                    // 段里已有划线时只借它的颜色 / 样式（顺带记下区间，用于删除与重叠判断），
                    // 绝不能把它的附注带进来——那是那一条划线的笔记，不属于这条新划线。
                    let old = self
                        .notes
                        .list(&self.cur_key)
                        .iter()
                        .find(|h| h.chapter == ch && h.start < b && a < h.end)
                        .map(|h| (h.start, h.end, h.color, h.style));
                    let (seed, color, style) = match old {
                        Some((sa, sb, c, s)) => (Some((sa, sb)), c, s),
                        None => (None, self.settings.hl_color, self.settings.hl_style),
                    };
                    self.note_edit = Some(NoteEdit {
                        a,
                        b,
                        text: String::new(),
                        color,
                        style,
                        seed,
                        carried: false,
                    });
                    self.note_pos = Some(pos);
                    self.note_peek = None;
                }
            }
        }

        if resp.dragged() {
            reader.drag_to(local.x, local.y);
            // 长按选中后继续拖动：同步更新笔记浮窗里待保存的划线区间。
            if reader.press.as_ref().map(|p| p.long).unwrap_or(false) {
                if let Some((a, b)) = reader.sel {
                    Self::sync_note_range(&mut self.note_edit, a, b);
                }
            }
            self.drag_last = Some((local.x, local.y));
            // 竖向拖拽给橡皮筋反馈（过伸/过载），让用户感知在往上还是往下操作。
            // 位移要够大才进入手势视觉，否则轻微抖动会闪一下提示文字。
            let sel_drag = reader.press.as_ref().map(|p| p.long).unwrap_or(false);
            let (px, py) = reader
                .press
                .as_ref()
                .map(|p| (p.x, p.y))
                .unwrap_or((local.x, local.y));
            let (dx, dy) = (local.x - px, local.y - py);
            // 上下手势（返回书架 / 书签）只归中间区域，和弹出菜单的可点区域一致。
            // 左右热区是翻页区：竖向分量一律忽略，否则起手带点斜向就会把翻页
            // 动画打断、误触上拉下拉。
            let mid = reader
                .press
                .as_ref()
                .map(|p| p.zone == Zone::Middle)
                .unwrap_or(true);
            // 翻页区里对斜向更宽容，中间区域保持严格的横向判定。
            // 中间区域是上下手势区：横向必须明显占优（1.8 倍）才起手翻页，
            // 否则上拉/下拉会被判成翻页，仿真卷边动画也会被顺手拉出来。
            // 方向在第一次明确占优时就锁死：斜着划时两个方向都不动，
            // 免得横向拖到一半、纵向分量刚好压过阈值，把页面弹一下。
            if self.drag_axis.is_none() {
                let (h, v) = (dx.abs(), dy.abs());
                if mid {
                    if h > FLIP_SLOP && h > v * AXIS_RATIO {
                        self.drag_axis = Some(1);
                    } else if v > V_DRAG_SLOP && v > h * AXIS_RATIO {
                        self.drag_axis = Some(-1);
                    }
                } else if h > FLIP_SLOP {
                    // 左右翻页区只有横滑：竖向分量一律不算。
                    self.drag_axis = Some(1);
                }
            }
            let horiz = self.drag_axis == Some(1) && dx.abs() > FLIP_SLOP;
            // 横向拖拽进入跟手翻页：画布跟着手指走，露出手势方向的邻页。
            // 「无动作」模式不起手翻页动画，交给松手时的轻扫判定直接切页。
            if !sel_drag && horiz && self.settings.anim != 2 {
                let w_pt = resp.rect.width().max(1.0);
                let dx_pt = dx / z;
                // 一次按压内可以换方向：拖回起手点、再反向拉出判定距离后，
                // 翻页方向跟着手指走，左右来回拖都能跟手。
                if let Some(f) = &mut self.flip {
                    let back = if f.dir > 0 {
                        dx > FLIP_BACK_SLOP
                    } else {
                        dx < -FLIP_BACK_SLOP
                    };
                    if back {
                        // 换向只翻方向、对调两侧已画好的邻页纹理，不丢弃整个手势：
                        // 早先这里直接 `flip = None`，反向那一页的纹理跟着一起扔，
                        // 下一帧要在 UI 线程上整页重画一次（60~90ms），
                        // 三页之间来回拖就会一顿一顿。
                        f.dir = -f.dir;
                        std::mem::swap(&mut f.tex, &mut f.alt);
                        f.wait = None;
                        f.release = None;
                        self.nav_dir = f.dir;
                    }
                }
                let dir = match &self.flip {
                    Some(f) => Some(f.dir),
                    None => {
                        let dir = if dx_pt < 0.0 { 1 } else { -1 };
                        // 章节首尾仍然可以起手翻页：跨章由 go_next / go_prev 接上，
                        // 只是没有邻页纹理可露，卷边照常跟着手指走（底下一层退回当前页）。
                        // 只有全书真正的首尾才不给翻页动画，避免拉出空白。
                        let ok = if dir > 0 {
                            reader.page + 1 < reader.page_count()
                                || reader.chapter + 1 < reader.chapter_count()
                        } else {
                            reader.page > 0 || reader.chapter > 0
                        };
                        if ok {
                            // 记下方向：预载窗口据此偏置。
                            self.nav_dir = dir;
                            self.flip = Some(Flip {
                                dir,
                                dx: 0.0,
                                release: None,
                                tex: None,
                                alt: None,
                                wait: None,
                                from: reader.page,
                                target: None,
                                apex: 0.5,
                            });
                            Some(dir)
                        } else {
                            None
                        }
                    }
                };
                if let Some(dir) = dir {
                    // 与方向相反的位移一律归零，避免已渲染的邻页跑到错误的一侧。
                    let mut d = if dir > 0 { dx_pt.min(0.0) } else { dx_pt.max(0.0) };
                    // 拖过一整页后加阻尼，最多再多拉一点，翻页手感更「有底」。
                    let over = d.abs() - w_pt;
                    if over > 0.0 {
                        d = d.signum() * (w_pt + rubber(over));
                    }
                    if let Some(f) = &mut self.flip {
                        f.dx = d;
                        f.release = None;
                        // 折痕拱起的位置跟着手指高度走：手指在哪儿拽，哪儿就被拉得最远。
                        f.apex = (local.y / z / resp.rect.height().max(1.0)).clamp(0.0, 1.0);
                    }
                    ui.ctx().request_repaint();
                }
            } else if self.flip.is_some() && sel_drag {
                // 只有长按选中后继续拖动才放弃翻页：方向已经锁死，
                // 手指划弧带来的纵向漂移不该把翻页动画取消掉。
                self.flip = None;
            }
            // 竖向橡皮筋同样只在中间区域出现，并且只在方向锁判成「上下」时：
            // 横向翻页途中不该让整页上下弹动（那会变成一次「往上抖动」）。
            self.v_drag = if mid
                && !sel_drag
                && self.flip.is_none()
                && self.drag_axis == Some(-1)
                && dy.abs() > V_DRAG_SLOP
            {
                Some(dy)
            } else {
                None
            };
            self.v_anim = None;
            // 跟手拖动时正文内容没变（只是换了绘制方式），不要每帧整页重渲染：
            // 一帧渲染两遍（当前页 + 邻页）会让帧时间翻倍，松手补完的卷页动画
            // 可能在两三帧里就跳完，看起来就像「没动画」。
            // 缓存键本身已覆盖滚动位置 / 选区 / 划线，键没变就自然不重渲染。
        } else if resp.drag_stopped() {
            let end = self
                .drag_last
                .take()
                .unwrap_or((local.x, local.y));
            // 手势结束：方向锁一并清掉，下一次按压重新判定。
            self.drag_axis = None;
            // 松手回弹：把橡皮筋位移收回 0（手势未生效时也能看到归位动画）。
            if let Some(d) = self.v_drag.take() {
                self.v_anim = Some((d, t));
            }
            if let Some(f) = self.flip.as_mut() {
                // 跟手翻页松手：越过阈值就补完翻页，否则回弹归零。
                let w_pt = resp.rect.width().max(1.0);
                // 除了位移阈值，再给「甩得快」一条豁免：短距离快速轻扫也翻页，
                // 手感才跟手（本来就是拖动辅助，点击翻页才是主路径）。
                let vel_x = ui.input(|i| i.pointer.velocity().x);
                let flicked = vel_x * (f.dir as f32) < -300.0 && f.dx.abs() > 12.0;
                let commit = f.dx.abs() > w_pt * FLIP_COMMIT || flicked;
                let target = if commit { -(f.dir as f32) * w_pt } else { 0.0 };
                // 补完动画的时长按剩余距离缩短：已经拖到位就立刻落定，
                // 不再固定跑满 0.24s，松手后的「拖尾感」就没了。
                let remain = (target - f.dx).abs() / w_pt.max(1.0);
                let secs = FLIP_SECS * (remain as f64).clamp(0.10, 1.0);
                f.release = Some((f.dx, t, target, secs));
                reader.press = None;
                ui.ctx().request_repaint();
            } else {
                let g = reader.end_gesture(t, end.0, end.1);
                self.apply_gesture(g, t);
            }
        } else if resp.clicked() {
            self.v_drag = None;
            if self.long_sel {
                // 松手时 egui 仍会把长按算作一次点击，这里直接吞掉，保留已弹出的浮窗。
                self.long_sel = false;
                reader.press = None;
                self.canvas_key = None;
                return;
            }
            if self.note_peek.is_some() {
                // 按在只读浮窗上（读内容）不算点空白处，别把浮窗关掉。
                if self.note_rect.is_some_and(|r| r.contains(pos)) {
                    reader.press = None;
                    self.canvas_key = None;
                    return;
                }
                // 只读笔记浮窗开着：点在同一条划线（线本身）上直接切到编辑浮窗，
                // 点别处只把它收起来，这次点击不翻页、不选字。
                reader.press = None;
                reader.sel = None;
                let hit =
                    Self::hit_highlight(self.notes.list(&self.cur_key), reader, local.x, local.y);
                self.note_peek = None;
                self.canvas_key = None;
                if let Some((a, b, note, false)) = hit {
                    self.open_note(a, b, note, Some(pos));
                }
                return;
            }
            if self.note_edit.is_some() {
                // 浮窗还开着：这次点击只用来关浮窗（自动保存），不翻页、不选字。
                reader.press = None;
                self.canvas_key = None;
                self.commit_note();
                return;
            }
            if self.aside_pop.is_some() {
                // 弹注浮窗开着：点正文任意处先收起浮窗。
                reader.press = None;
                self.aside_pop = None;
                self.canvas_key = None;
                return;
            }
            // 弹注锚点：点注标弹出注释正文。命中测试用排版坐标，纵坐标补上滚动量。
            let off0 = reader.offset_at(local.x, local.y);
            if let Some(text) = reader.noteref_at(off0, local.x, local.y + reader.scroll) {
                reader.press = None;
                reader.sel = None;
                self.aside_pop = Some((text, pos));
                self.canvas_key = None;
                return;
            }
            match Self::hit_highlight(self.notes.list(&self.cur_key), reader, local.x, local.y) {
                // 点划线尾端的胶囊标记：只弹只读浮窗，改笔记要点划线本身。
                Some((a, b, note, true)) => {
                    reader.press = None;
                    reader.sel = None;
                    self.note_peek = Some((a, b, note, pos));
                    self.canvas_key = None;
                }
                // 点到划线本身（线上下 16px、左右 8px）：弹出笔记浮窗（查看 / 修改 / 删除），不翻页。
                // 只认画出来的那条线，点正文其他位置不算，避免整段文字都能弹窗。
                Some((a, b, note, false)) => {
                    reader.press = None;
                    reader.sel = None;
                    self.open_note(a, b, note, Some(pos));
                    self.canvas_key = None;
                }
                None => {
                    self.note_pos = None;
                    let g = reader.end_gesture(t, local.x, local.y);
                    self.apply_gesture(g, t);
                }
            }
        }
    }

    /// 本次点击落在哪条划线上：(起点, 终点, 附注, 是否点在尾端胶囊上)。
    /// 命中测试用排版坐标，点击坐标要先补上当前滚动量。
    fn hit_highlight(
        list: &[crate::settings::Highlight],
        reader: &reader::Reader,
        x: f32,
        y: f32,
    ) -> Option<(usize, usize, String, bool)> {
        let ch = reader.chapter;
        if let Some((a, b)) = note_dots_at(list, reader, x, y) {
            let note = list
                .iter()
                .find(|h| h.chapter == ch && h.start == a && h.end == b)
                .map(|h| h.note.clone())
                .unwrap_or_default();
            return Some((a, b, note, true));
        }
        let ly = y + reader.scroll;
        list.iter()
            .find(|h| h.chapter == ch && reader.layout.hit_underline(h.start, h.end, x, ly))
            .map(|h| (h.start, h.end, h.note.clone(), false))
    }

    /// 选区手柄的屏幕坐标（起点在首行左端、终点在末行右端）。
    fn sel_handle_positions(&self) -> Option<(egui::Pos2, egui::Pos2)> {
        let base = self.canvas_rect?;
        let z = self.ui_zoom();
        let r = self.reader.as_ref()?;
        let ((x0, y0), (x1, y1)) = r.handle_points()?;
        let conv = |x: f32, y: f32| pos2(base.left() + x / z, base.top() + (y - r.scroll) / z);
        Some((conv(x0, y0), conv(x1, y1)))
    }

    /// 选区整体的屏幕矩形（含跨行范围），浮窗靠它避让。
    fn sel_screen_rect(&self) -> Option<Rect> {
        let base = self.canvas_rect?;
        let z = self.ui_zoom();
        let r = self.reader.as_ref()?;
        let (x, y, w, h) = r.selection_rect()?;
        Some(Rect::from_min_size(
            pos2(base.left() + x / z, base.top() + (y - r.scroll) / z),
            vec2(w / z, h / z),
        ))
    }

    /// 手柄拖动：按下手柄附近即接管输入，拖动期间实时伸缩选区并显示放大镜。
    fn handle_drag(&mut self, ui: &egui::Ui, resp: &egui::Response, z: f32) -> bool {
        if self.sel_handle.is_none() {
            let down = ui.input(|i| i.pointer.any_down());
            if down {
                let press = ui.input(|i| i.pointer.press_origin());
                if let (Some(p), Some((hs, he))) = (press, self.sel_handle_positions()) {
                    // 按在笔记浮窗上时不算抓手柄：命中半径 26 点会伸进浮窗边缘，
                    // 否则点浮窗按钮会莫名其妙变成拖选区。
                    let on_pop = self.note_rect.is_some_and(|r| r.contains(p));
                    if resp.rect.contains(p) && !on_pop {
                        let (ds, de) = ((p - hs).length(), (p - he).length());
                        if ds.min(de) <= HANDLE_HIT {
                            let is_start = ds <= de;
                            let fixed = self
                                .reader
                                .as_ref()
                                .and_then(|r| r.sel)
                                .map(|(a, b)| if is_start { b } else { a });
                            self.sel_handle = Some(if is_start {
                                SelHandle::Start
                            } else {
                                SelHandle::End
                            });
                            self.sel_fixed = fixed;
                            if let Some(r) = &mut self.reader {
                                r.press = None;
                            }
                            self.v_drag = None;
                            self.v_anim = None;
                            self.menu = None;
                        }
                    }
                }
            }
        }
        if self.sel_handle.is_none() {
            return false;
        }
        if !ui.input(|i| i.pointer.any_down()) {
            self.sel_handle = None;
            self.sel_fixed = None;
            self.canvas_key = None;
            ui.ctx().request_repaint();
            return true;
        }
        if let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
            let local = (p - resp.rect.min) * z;
            if let (Some(fixed), Some(r)) = (self.sel_fixed, &mut self.reader) {
                r.drag_handle(fixed, local.x, local.y);
            }
            // 拖手柄微调选区时，笔记浮窗里待保存的区间跟着一起变。
            if let Some((a, b)) = self.reader.as_ref().and_then(|r| r.sel) {
                Self::sync_note_range(&mut self.note_edit, a, b);
            }
            self.canvas_key = None;
        }
        ui.ctx().request_repaint();
        true
    }

    /// 选区两端的手柄与拖动时的放大镜（兼容触屏精细选字）。
    fn selection_overlay(&mut self, ctx: &egui::Context, th: theme::Theme) {
        let (hs, he) = match self.sel_handle_positions() {
            Some(v) => v,
            None => return,
        };
        let acc = accent(th);
        let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("sel_handles"));
        let p = ctx.layer_painter(layer);
        for c in [hs, he] {
            p.circle_filled(c, HANDLE_R + 1.2, Color32::WHITE);
            p.circle_filled(c, HANDLE_R, acc);
            p.line_segment(
                [pos2(c.x, c.y - HANDLE_R - 4.0), pos2(c.x, c.y - 1.0)],
                egui::Stroke::new(1.0, acc),
            );
        }
        if self.sel_handle.is_some() {
            // 拖动端可能因跨过另一端而换了方向，按指针最近的手柄定位放大镜。
            let at = match ctx.input(|i| i.pointer.interact_pos()) {
                Some(q) => {
                    if (q - hs).length() <= (q - he).length() {
                        hs
                    } else {
                        he
                    }
                }
                None => match self.sel_handle {
                    Some(SelHandle::Start) => hs,
                    _ => he,
                },
            };
            if let (Some(tex), Some(rect)) =
                (self.canvas.as_ref().map(|t| t.id()), self.canvas_rect)
            {
                magnifier(&p, tex, rect, at, acc);
            }
        }
    }

    /// 翻页并播放动画：点按 / 键盘 / 滚轮与拖动共用同一条翻页管线，
    /// 滑动样式两页横向错位、仿真样式卷边扫过，翻页期间页眉页脚交叉淡化。
    fn turn_page(&mut self, next: bool, t: f64) {
        // 记下方向：插图预载窗口据此偏置，往回连翻时前面的页才会提前解码。
        self.nav_dir = if next { 1 } else { -1 };
        // 上一次翻页动画还没补完就先落位，否则两次动画叠在一起会乱跳。
        self.flush_flip();
        let (cur_page, can) = match &self.reader {
            Some(r) => {
                let can = if next {
                    r.page + 1 < r.page_count() || r.chapter + 1 < r.chapter_count()
                } else {
                    r.page > 0 || r.chapter > 0
                };
                (r.page, can)
            }
            None => return,
        };
        if !can {
            return;
        }
        // 翻页即离开这一页：浮窗还开着就先把编辑写回（此时章 / 页还没变，写回位置是对的）。
        self.commit_note();
        self.aside_pop = None;
        // 无动作样式直接落位：翻页即时完成，不播任何过渡。
        if self.settings.anim == 2 {
            let ok = match &mut self.reader {
                Some(r) => {
                    if next {
                        r.go_next()
                    } else {
                        r.go_prev()
                    }
                }
                None => false,
            };
            if ok {
                // 刚翻过去的那一页纹理还在画布上，存回缓存，翻回来不用重绘。
                self.stash_canvas();
            }
            self.canvas_key = None;
            return;
        }
        let w = self.canvas_rect.map(|r| r.width()).unwrap_or(400.0);
        let dir: i8 = if next { 1 } else { -1 };
        // 点按翻页同样走跟手翻页那条管线：旧页当画布、新页当邻页，
        // 动画期间两页同时可见，落位时新页纹理已经在缓存里，不再「闪一下 / 加载一下」。
        self.flip = Some(Flip {
            dir,
            dx: 0.0,
            release: Some((0.0, t, -(dir as f32) * w, FLIP_SECS)),
            tex: None,
            alt: None,
            wait: None,
            from: cur_page,
            target: None,
            apex: 0.5,
        });
        // 邻页纹理立刻渲染：动画第一帧就有底衬，不会先露一帧纸面。
        self.prepare_flip_tex();
        self.ctx.request_repaint();
    }

    /// 跳章（菜单里的上一章 / 下一章）也播翻页动画，落位时直接跳目标章首页。
    /// 旧路径是 `jump_to` 硬切，翻页那一刻章节名与页码会整块跳变，看着像闪一下。
    fn turn_chapter(&mut self, next: bool, t: f64) {
        let (cur_page, target) = match &self.reader {
            Some(r) => {
                let n = r.chapter_count();
                let ch = r.chapter;
                let target = if next {
                    if ch + 1 < n {
                        Some(ch + 1)
                    } else {
                        None
                    }
                } else if ch > 0 {
                    Some(ch - 1)
                } else {
                    None
                };
                match target {
                    Some(_) => (r.page, target),
                    None => return,
                }
            }
            None => return,
        };
        self.nav_dir = if next { 1 } else { -1 };
        self.flush_flip();
        // 换章即离开这一章：浮窗还开着就先把编辑写回（此时章还没变，写回位置是对的）。
        self.commit_note();
        self.aside_pop = None;
        // 目标章的预载版面不在手里：退回硬切，别为了动画现场解析排版。
        if !self.chapter_preloaded(next) {
            self.jump_chapter(next);
            return;
        }
        if self.settings.anim == 2 {
            self.jump_chapter(next);
            return;
        }
        let w = self.canvas_rect.map(|r| r.width()).unwrap_or(400.0);
        let dir: i8 = if next { 1 } else { -1 };
        self.flip = Some(Flip {
            dir,
            dx: 0.0,
            release: Some((0.0, t, -(dir as f32) * w, FLIP_SECS)),
            tex: None,
            alt: None,
            wait: None,
            from: cur_page,
            target,
            apex: 0.5,
        });
        self.prepare_flip_tex();
        self.ctx.request_repaint();
    }

    /// 目标章（下一章 / 上一章）的预载版面是否就绪。
    fn chapter_preloaded(&self, next: bool) -> bool {
        let r = match &self.reader {
            Some(r) => r,
            None => return false,
        };
        let target = if next {
            r.chapter + 1
        } else {
            r.chapter.wrapping_sub(1)
        };
        let pre = if next {
            r.pre_next.as_ref()
        } else {
            r.pre_prev.as_ref()
        };
        pre.is_some_and(|p| p.chapter == target)
    }

    /// 硬切到上一章 / 下一章首页（预载版面没就绪时的兜底）。
    fn jump_chapter(&mut self, next: bool) {
        let target = match &self.reader {
            Some(r) => {
                let n = r.chapter_count();
                let ch = r.chapter;
                if next {
                    if ch + 1 < n {
                        Some(ch + 1)
                    } else {
                        None
                    }
                } else if ch > 0 {
                    Some(ch - 1)
                } else {
                    None
                }
            }
            None => return,
        };
        if let (Some(t), Some(r)) = (target, self.reader.as_mut()) {
            // 换章后旧章的划线区间全部失效，只读浮窗要先收掉。
            self.note_peek = None;
            r.jump_to(t, 0);
            self.canvas_key = None;
        }
    }

    /// 起手翻页时把邻页纹理先渲染好（动画首帧就能两页同框）。
    fn prepare_flip_tex(&mut self) {
        let rect = match self.canvas_rect {
            Some(r) => r,
            None => return,
        };
        let z = self.ui_zoom();
        let ppp = self.ctx.pixels_per_point() / z;
        let w_px = (rect.width() * z).round().max(1.0);
        let h_px = (rect.height() * z).round().max(1.0);
        let ctx = self.ctx.clone();
        self.ensure_flip_tex(&ctx, w_px, h_px, ppp);
    }

    /// 缓存里的邻页纹理（键命中就直接复用，省掉一次整页重绘）。
    /// 命中时把条目挪到队尾：淘汰按「最久没用的先走」，刚看过的那几页
    /// 不会被紧接着的预载成品挤掉（否则来回拖时反向那一页正好已被淘汰，
    /// 只能现场整页重画，手感就是一顿）。
    fn cached_page(&mut self, key: u64) -> Option<egui::TextureHandle> {
        let pos = self.page_cache.iter().position(|(k, _)| *k == key)?;
        let (k, t) = self.page_cache.remove(pos);
        let tex = t.clone();
        self.page_cache.push((k, t));
        Some(tex)
    }

    /// 缓存页纹理的页数上限：来回拖 + 预载窗口几页，8 页就够用。
    fn cache_pages() -> usize {
        crate::budget::current().page_pages
    }

    /// 页纹理的字节上限（RGBA）。1080p 一页约 8MB，8 页约 64MB；
    /// 高 DPI 屏一页能到 24MB，只按页数卡会吃到几百兆，所以再按字节兜一道底。
    fn cache_bytes() -> usize {
        crate::budget::current().page_bytes
    }

    /// 缓存是否还需要再淘汰一页：超页数，或超字节且不止一页。
    /// 「不止一页」这半句是必须的：刚画好的那一页刚入队就被自己的字节数挤掉，
    /// 等于每帧都白画一遍——高 DPI 屏一页 24MB，单页超限时也只能留着它。
    fn cache_over(len: usize, bytes: usize) -> bool {
        len > Self::cache_pages() || (bytes > Self::cache_bytes() && len > 1)
    }

    /// 存一页纹理进缓存：已存在就不重复占位；超页数 / 超字节就淘汰最旧的。
    fn put_cache(&mut self, key: u64, tex: egui::TextureHandle) {
        if self.page_cache.iter().any(|(k, _)| *k == key) {
            return;
        }
        self.page_cache.push((key, tex));
        let mut bytes: usize = self
            .page_cache
            .iter()
            .map(|(_, t)| {
                let s = t.resolution();
                s[0] * s[1] * 4
            })
            .sum();
        while Self::cache_over(self.page_cache.len(), bytes) {
            let (_, old) = self.page_cache.remove(0);
            let s = old.resolution();
            bytes = bytes.saturating_sub(s[0] * s[1] * 4);
        }
    }

    /// 把当前画布纹理存回缓存：刚翻过去的那一页已经在显存里，
    /// 翻回来时直接复用，不必再重绘一遍。
    fn stash_canvas(&mut self) {
        // 缺图的画布不进缓存：图落地后补画的版本才有资格被翻回来复用。
        if self.canvas_missing.is_some() {
            return;
        }
        let key = match self.canvas_key {
            Some(k) => k,
            None => return,
        };
        // 这一页可能已经在缓存里（命中会把它挪到队尾），那就别再挤掉另一页的纹理。
        if self.cached_page(key).is_some() {
            return;
        }
        if let Some(tex) = self.canvas.clone() {
            self.put_cache(key, tex);
        }
    }

    /// 渲染任意一页为纹理（当前页 / 邻页 / 预渲染共用一条管线）。
    /// `lazy_imgs` 为真时插图解码丢给后台线程，本帧缺图就返回 `None`
    /// （预载用：不占用 UI 线程等解码，图齐了下一帧再画）。
    #[allow(clippy::too_many_arguments)]
    fn render_page_tex(
        &mut self,
        ctx: &egui::Context,
        scroll: f32,
        range: Option<(usize, usize)>,
        w_px: f32,
        h_px: f32,
        scale: f32,
        hl: &[(usize, usize, [u8; 3], u8, bool)],
        name: String,
        lazy_imgs: bool,
    ) -> Option<egui::TextureHandle> {
        let th = self.settings.theme();
        let reader = self.reader.as_mut()?;
        let ch = reader.chapter;
        let renderer = self.renderer.as_mut()?;
        renderer.async_imgs = lazy_imgs;
        let fr = Frame {
            layout: &reader.layout,
            view: &reader.view,
            theme: th,
            width: w_px.max(1.0) as u32,
            height: h_px.max(1.0) as u32,
            scroll,
            selection: None,
            page: range,
            scale,
            highlights: hl,
        };
        let book = &reader.book;
        let pm = renderer.render(&fr, &|src| book.read_relative(ch, src));
        renderer.async_imgs = false;
        if renderer.take_img_missed() {
            // 图还没解好，这一页先不缓存，等后台线程交活后重画。
            ctx.request_repaint();
            return None;
        }
        let img = egui::ColorImage::from_rgba_premultiplied(
            [pm.width() as usize, pm.height() as usize],
            pm.data(),
        );
        Some(ctx.load_texture(name, img, egui::TextureOptions::LINEAR))
    }

    /// 预渲染邻章翻过去要落的那一页（下一章首页 / 上一章末页）。
    /// 这样跨章翻页时画布直接命中缓存纹理，只剩切章，不再现场重绘一整页。
    fn prefetch_chapter_tex(
        &mut self,
        ctx: &egui::Context,
        delta: i32,
        w_px: f32,
        h_px: f32,
        scale: f32,
    ) -> bool {
        let (target, last) = match self.reader.as_ref() {
            Some(r) => ((r.chapter as i32 + delta).max(0) as usize, delta < 0),
            None => return false,
        };
        let info = match self.chapter_page_info(target, last, scale) {
            Some(i) => i,
            None => return false,
        };
        if self.cached_page(info.key).is_some() {
            return false;
        }
        if self
            .prefetcher
            .as_ref()
            .is_some_and(|p| p.queued.contains(&info.key))
        {
            return true;
        }
        if self.prefetch_fail.contains(&info.key) {
            return false;
        }
        // 邻章那页的行快照取自邻章的预载版面（坐标与整章版面一致，画出来对得上）。
        let (lines, pad_x, view, base) = {
            let r = match self.reader.as_ref() {
                Some(r) => r,
                None => return false,
            };
            let pre = if delta < 0 {
                r.pre_prev.as_ref()
            } else {
                r.pre_next.as_ref()
            };
            let p = match pre {
                Some(p) if p.chapter == info.ch => p,
                _ => return false,
            };
            let (a, b) = match info.range {
                Some(v) => v,
                None => p.layout.visible_range(info.top, info.top + r.h),
            };
            let lines = crate::render::prefetch::slice_lines(&p.layout.lines, a, b);
            let base = crate::epub::container::dir_of(
                r.book
                    .chapters
                    .get(info.ch)
                    .map(|c| c.name.as_str())
                    .unwrap_or(""),
            );
            (
                lines,
                p.layout.pad_x,
                std::sync::Arc::new(p.view.clone()),
                base,
            )
        };
        let job = crate::render::prefetch::PageJob {
            key: info.key,
            path: match self.reader.as_ref() {
                Some(r) => r.book.path.clone(),
                None => return false,
            },
            base,
            chapter: info.ch,
            // 邻章边界页没有「当前页号」这回事：用哨兵值跳过「已翻过去」判断。
            page: usize::MAX,
            theme: self.settings.theme(),
            width: w_px.max(1.0) as u32,
            height: h_px.max(1.0) as u32,
            scroll: info.top,
            scale,
            size: self.settings.size,
            view,
            lines,
            pad_x,
            highlights: info.hl.clone(),
        };
        if let Some(p) = &mut self.prefetcher {
            // 邻章那页是紧接着要翻到的一页，优先级与「下一页」同级：
            // 跨章翻页时它必须已经在后台画好，不能排在旧页后面等。
            let prio = if delta > 0 { 1 } else { 4 };
            if p.submit(job, prio) {
                self.push_slot(info.key);
                ctx.request_repaint();
            }
        }
        true
    }

    /// 当前章前后几页的插图一次性丢给后台解码（不画页面，只排队）。
    /// 逐帧预渲染每次只能发现一张缺图，解码线程常常空转；这里一次排满，
    /// 连续彩页翻页时才不会一页一停地等图。
    /// 窗口按翻页方向偏置：顺着翻的方向多排几页，逆方向少排。
    /// 「从第 11 页往回滚到开头的彩图」正是被对称窗口坑到的——彩图要到
    /// 第 6 页才进窗口，那时才开始解码，5 张大图根本来不及。
    fn prewarm_local_images(&mut self, ppp: f32) -> bool {
        // 顺方向窗口：整章彩页时一页就是一张大图，往回连翻 10 页很正常，
        // 窗口窄了就永远在「追着手指解码」。
        const AHEAD: i32 = 10;
        // 逆方向窗口只要够接住「翻过头再翻回来」的那几页。
        const BEHIND: i32 = 3;
        const PER_CALL: usize = 8;
        let theme = self.settings.theme();
        // 窗口跟着翻页方向走：`fwd` 是手指正翻向的那一侧，永远拿宽窗口。
        // 早先这里按 nav_dir 互换两个宽度，回翻时宽窗口反而给了「翻回去的那一侧」，
        // 手指真正去的方向只剩 3 页，回翻彩页就只能一路追着解码。
        let (srcs, ch) = {
            let reader = match self.reader.as_ref() {
                Some(r) => r,
                None => return false,
            };
            let mut srcs: Vec<(String, u32, u32, u8)> = Vec::new();
            let cur = reader.page as i32;
            let ranges = reader
                .layout
                .page_line_ranges(reader.h, reader.pad_y());
            let n = reader.layout.lines.len();
            // 按「下一张要显示的先后」排队：手指正翻向的那一页图排最前，
            // 反方向那几页排在后面。距离一样时顺序取当前翻页方向，
            // 快速连翻时解码线程才不会把时间花在刚翻过去的那几页上。
            let mut pages: Vec<(i32, u8)> = Vec::with_capacity((AHEAD + BEHIND) as usize + 1);
            pages.push((cur, 0));
            let (fwd, bwd) = if self.nav_dir >= 0 { (1, -1) } else { (-1, 1) };
            let mut prio = 1u8;
            for dist in 1..=AHEAD.max(BEHIND) {
                for (dir, limit) in [(fwd, AHEAD), (bwd, BEHIND)] {
                    if dist > limit {
                        continue;
                    }
                    pages.push((cur + dir * dist, prio));
                    prio = prio.saturating_add(1);
                }
            }
            for (pg, prio) in pages {
                if pg < 0 || pg as usize >= ranges.len() {
                    continue;
                }
                let (a, b) = ranges[pg as usize];
                for line in reader.layout.lines.get(a..b.min(n)).unwrap_or(&[]) {
                    for cell in &line.cells {
                        let bx = match &cell.r#box {
                            Some(b) if b.kind == crate::layout::BoxKind::Image => b,
                            _ => continue,
                        };
                        if bx.src.is_empty() {
                            continue;
                        }
                        let tw = ((cell.width.max(1.0) * ppp).round() as u32).max(1);
                        let th =
                            (((cell.bottom - cell.top).max(1.0) * ppp).round() as u32).max(1);
                        srcs.push((bx.src.clone(), tw, th, prio));
                    }
                }
            }
            (srcs, reader.chapter)
        };
        if srcs.is_empty() {
            return false;
        }
        let reader = match self.reader.as_ref() {
            Some(r) => r,
            None => return false,
        };
        let renderer = match self.renderer.as_mut() {
            Some(r) => r,
            None => return false,
        };
        let load = |src: &str| reader.book.resource_names(ch, src);
        renderer.prewarm_images((&reader.book.path, &load), Some((theme.fg, theme.bg)), &srcs, PER_CALL)
    }

    /// 邻章边界页的插图提前丢给后台解码：彩页章节连续几页都是大图，
    /// 等翻到那一页才开始解码，翻页就会一页一停地卡。
    fn prewarm_chapter_images(&mut self, delta: i32, scale: f32) -> bool {
        // 邻章边界一次多排几页：整章彩页时，跨章翻过去还要连续翻好几页。
        const PAGES: usize = 6;
        let theme = self.settings.theme();
        let (srcs, ch) = {
            let reader = match self.reader.as_ref() {
                Some(r) => r,
                None => return false,
            };
            let target = reader.chapter as i32 + delta;
            if target < 0 || target as usize >= reader.book.chapters.len() {
                return false;
            }
            let target = target as usize;
            let pre = if delta < 0 {
                reader.pre_prev.as_ref()
            } else {
                reader.pre_next.as_ref()
            };
            let p = match pre {
                Some(p) if p.chapter == target => p,
                _ => return false,
            };
            let pad_y = reader.pad_y();
            let ranges = p.layout.page_line_ranges(reader.h, pad_y);
            if ranges.is_empty() {
                return false;
            }
            let lo = if delta < 0 {
                ranges.len().saturating_sub(PAGES)
            } else {
                0
            };
            let hi = if delta < 0 {
                ranges.len()
            } else {
                ranges.len().min(PAGES)
            };
            let mut srcs: Vec<(String, u32, u32, u8)> = Vec::new();
            for pg in lo..hi {
                // 优先级按「离邻章入口的页数」排：跨章后第一页最急。
                let dist = if delta < 0 {
                    (hi - 1 - pg) as u8
                } else {
                    (pg - lo) as u8
                };
                let prio = dist * 2 + 1;
                let (a, b) = ranges[pg];
                for line in p.layout.lines.get(a..b.min(p.layout.lines.len())).unwrap_or(&[]) {
                    for cell in &line.cells {
                        let bx = match &cell.r#box {
                            Some(b) if b.kind == crate::layout::BoxKind::Image => b,
                            _ => continue,
                        };
                        if bx.src.is_empty() {
                            continue;
                        }
                        let tw = ((cell.width.max(1.0) * scale).round() as u32).max(1);
                        let th =
                            (((cell.bottom - cell.top).max(1.0) * scale).round() as u32).max(1);
                        srcs.push((bx.src.clone(), tw, th, prio));
                    }
                }
            }
            (srcs, target)
        };
        if srcs.is_empty() {
            return false;
        }
        let reader = match self.reader.as_ref() {
            Some(r) => r,
            None => return false,
        };
        let renderer = match self.renderer.as_mut() {
            Some(r) => r,
            None => return false,
        };
        let load = |src: &str| reader.book.resource_names(ch, src);
        renderer.prewarm_images((&reader.book.path, &load), Some((theme.fg, theme.bg)), &srcs, 8)
    }

    /// 算出邻章要落的那一页（章节号 / 缓存键 / 页顶 / 行区间 / 高亮）。
    /// 当前章还没切过去，版面只能用预载版本，因此键也必须按预载版面的行数算。
    /// `last` 为 true 取该章末页（章首往回翻），false 取首页（章末往前翻 / 跳章）。
    fn chapter_page_info(&self, target: usize, last: bool, scale: f32) -> Option<ChapterPage> {
        let theme_key = self.settings.theme_key();
        let cur_key = self.cur_key.clone();
        let reader = self.reader.as_ref()?;
        let pad_y = reader.pad_y();
        if target >= reader.book.chapters.len() {
            return None;
        }
        let pre = if target < reader.chapter {
            reader.pre_prev.as_ref()
        } else {
            reader.pre_next.as_ref()
        };
        let p = match pre {
            Some(p) if p.chapter == target => p,
            _ => return None,
        };
        let tops = p.layout.page_tops(reader.h, pad_y);
        let ranges = p.layout.page_line_ranges(reader.h, pad_y);
        let pg = if last {
            ranges.len().saturating_sub(1)
        } else {
            0
        };
        let top = *tops.get(pg)?;
        let range = ranges
            .get(pg)
            .copied()
            .filter(|(a, b)| b > a)
            .map(|(a, b)| (a, b - 1));
        let hl = self.notes.ranges(&cur_key, target);
        let key = page_key_of(
            target,
            p.layout.lines.len(),
            top,
            reader.w,
            reader.h,
            p.layout.pad_x,
            reader.spacing,
            None,
            theme_key,
            &hl,
            scale,
            reader.typo_epoch(),
        );
        Some(ChapterPage {
            ch: target,
            key,
            top,
            range,
            hl,
        })
    }

    /// 用邻章的预载版面渲染一页纹理（异步插图：缺图返回 `None`，等图好了再画）。
    fn render_chapter_page_tex(
        &mut self,
        ctx: &egui::Context,
        info: &ChapterPage,
        w_px: f32,
        h_px: f32,
        scale: f32,
        lazy_imgs: bool,
    ) -> Option<egui::TextureHandle> {
        let th = self.settings.theme();
        let (pre_view, pre_layout, book) = {
            let reader = self.reader.as_ref()?;
            let pre = if info.ch < reader.chapter {
                reader.pre_prev.as_ref()
            } else {
                reader.pre_next.as_ref()
            };
            let p = match pre {
                Some(p) if p.chapter == info.ch => p,
                _ => return None,
            };
            (&p.view, &*p.layout, &reader.book)
        };
        let renderer = self.renderer.as_mut()?;
        let fr = Frame {
            layout: pre_layout,
            view: pre_view,
            theme: th,
            width: w_px.max(1.0) as u32,
            height: h_px.max(1.0) as u32,
            scroll: info.top,
            selection: None,
            page: info.range,
            scale,
            highlights: &info.hl,
        };
        renderer.async_imgs = lazy_imgs;
        let pm = renderer.render(&fr, &|src| book.read_relative(info.ch, src));
        renderer.async_imgs = false;
        if renderer.take_img_missed() {
            return None;
        }
        let img = egui::ColorImage::from_rgba_premultiplied(
            [pm.width() as usize, pm.height() as usize],
            pm.data(),
        );
        let name = format!(
            "chap_{}",
            FLIP_TEX_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        Some(ctx.load_texture(name, img, egui::TextureOptions::LINEAR))
    }

    /// 渲染翻页手势要露出的邻页（本章内相邻页，章末 / 章首则用邻章那一页）。
    /// 优先取预渲染缓存；缓存没命中才现场渲染，并且渲染用异步插图模式，
    /// 不让一整页插图解码卡住拖动的那一帧。
    fn ensure_flip_tex(&mut self, ctx: &egui::Context, w_px: f32, h_px: f32, scale: f32) {
        let (dir, lazy) = match &self.flip {
            Some(f) => (f.dir, f.release.is_none()),
            None => return,
        };
        // 跳章动画：邻页就是目标章的首页（不是邻章的末页），按目标章单独取版面。
        if let Some(tc) = self.flip.as_ref().and_then(|f| f.target) {
            self.ensure_chapter_flip_tex(ctx, tc, false, w_px, h_px, scale, lazy);
            return;
        }
        let (top, range, key, hl) = {
            let reader = match self.reader.as_ref() {
                Some(r) => r,
                None => return,
            };
            let target = reader.page as i32 + dir as i32;
            if target < 0 || target as usize >= reader.page_count() {
                // 本章到头了：邻页就是下一章首页 / 上一章末页，交给邻章预载版面。
                let tc = (reader.chapter as i32 + dir as i32).max(0) as usize;
                self.ensure_chapter_flip_tex(ctx, tc, dir < 0, w_px, h_px, scale, lazy);
                return;
            }
            let (top, range) = match reader.page_frame(target as usize) {
                Some(v) => v,
                None => return,
            };
            let hl = self.notes.ranges(&self.cur_key, reader.chapter);
            let key = page_key(reader, top, None, self.settings.theme_key(), &hl, scale);
            (top, range, key, hl)
        };
        // 反方向邻页的缓存键（同章内才有）：来回拖换向时用它的缓存兜底。
        let alt_key = self.flip_alt_key(dir, scale, &hl);
        if let Some(tex) = self.cached_page(key) {
            if let Some(f) = &mut self.flip {
                f.tex = Some(tex);
            }
            self.fill_flip_alt(alt_key);
            return;
        }
        // 这一页的插图还在后台解码：先不重排正文，等图落地（交付代数变了）再画一次。
        // 后台已经没有待解的图时，说明该到的都到了（或根本读不出来），直接重画。
        let (gen, busy) = match self.renderer.as_ref() {
            Some(r) => (r.img_gen(), r.img_busy()),
            None => (0, false),
        };
        if let Some((wk, wg)) = self.flip.as_ref().and_then(|f| f.wait) {
            if wk == key && wg == gen && busy {
                return;
            }
        }
        // 手指还压在屏上：这一页交给后台线程画，UI 线程绝不在拖动中现场整页绘制。
        // 现场画一页要 60~90ms，正好卡在「拖出去再拖回来」那一下上；
        // 后台画好之前先露纸面（滑动是邻页留白、仿真是一层纸色），一两帧就补上。
        if self.flip.as_ref().is_some_and(|f| f.release.is_none()) {
            let queued = self
                .prefetcher
                .as_ref()
                .is_some_and(|p| p.queued.contains(&key));
            let submitted = !queued
                && self.submit_page_job(
                    dir as i32,
                    1,
                    w_px,
                    h_px,
                    scale,
                    self.settings.theme_key(),
                );
            if queued || submitted {
                ctx.request_repaint();
                return;
            }
            // 后台排不进去（队列满 / 预载线程不在）：只能现场画，否则这一页永远不出现。
        }
        let name = format!(
            "flip_{}",
            FLIP_TEX_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        // `lazy` 为真（手指还压着拖动）：插图交给后台解码，缺图先返回 None 不阻塞手感。
        // 为假（点按 / 键盘翻页已进入补完动画）：同步把插图一起画完，保证动画第一帧
        // 邻页纹理就在手里，不会因为缺图让整屏露纸色闪白。
        let tex = match self.render_page_tex(ctx, top, range, w_px, h_px, scale, &hl, name, lazy) {
            Some(t) => t,
            None => {
                // 插图在后台解码：这一帧先露纸面，图好了下一帧自动补上。
                let gen = self.renderer.as_ref().map(|r| r.img_gen()).unwrap_or(0);
                if let Some(f) = &mut self.flip {
                    f.wait = Some((key, gen));
                }
                ctx.request_repaint();
                return;
            }
        };
        self.put_cache(key, tex.clone());
        if let Some(f) = &mut self.flip {
            f.tex = Some(tex);
        }
        self.fill_flip_alt(alt_key);
    }

    /// 反方向邻页的缓存键（同章内才有）：来回拖换向时用它的缓存兜底。
    fn flip_alt_key(
        &self,
        dir: i8,
        scale: f32,
        hl: &[(usize, usize, [u8; 3], u8, bool)],
    ) -> Option<u64> {
        let r = self.reader.as_ref()?;
        let t = r.page as i32 - dir as i32;
        if t < 0 || t as usize >= r.page_count() {
            return None;
        }
        let (atop, _) = r.page_frame(t as usize)?;
        Some(page_key(r, atop, None, self.settings.theme_key(), hl, scale))
    }

    /// 反方向邻页的纹理已在缓存里就直接挂到 `flip.alt`：
    /// 一次按压里换向时不用等预载、也不用现场重画。
    fn fill_flip_alt(&mut self, key: Option<u64>) {
        if self.flip.as_ref().is_some_and(|f| f.alt.is_some()) {
            return;
        }
        let key = match key {
            Some(k) => k,
            None => return,
        };
        if let Some(tex) = self.cached_page(key) {
            if let Some(f) = &mut self.flip {
                f.alt = Some(tex);
            }
        }
    }

    /// 反方向邻页还没落位时每帧补试一次：来回拖换向的那一刻纹理已经备好，
    /// 就不用等 UI 线程现场画（那一下 60~90ms，正是「拖回来卡一下」的来源）。
    /// 只在同章内补：跨章邻页由 `ensure_chapter_flip_tex` 自己管。
    fn retry_flip_alt(&mut self, scale: f32) {
        let dir = match &self.flip {
            Some(f) if f.alt.is_none() && f.target.is_none() => f.dir,
            _ => return,
        };
        let hl = match self.reader.as_ref() {
            Some(r) => self.notes.ranges(&self.cur_key, r.chapter),
            None => return,
        };
        let key = self.flip_alt_key(dir, scale, &hl);
        self.fill_flip_alt(key);
    }

    /// 跨章跟手翻页：露出邻章的首页 / 末页纹理（和邻章预载共用同一套版面与缓存键）。
    fn ensure_chapter_flip_tex(
        &mut self,
        ctx: &egui::Context,
        target: usize,
        last: bool,
        w_px: f32,
        h_px: f32,
        scale: f32,
        lazy: bool,
    ) {
        let info = match self.chapter_page_info(target, last, scale) {
            Some(i) => i,
            None => return,
        };
        if let Some(tex) = self.cached_page(info.key) {
            if let Some(f) = &mut self.flip {
                f.tex = Some(tex);
            }
            return;
        }
        // 邻章那一页的插图也还在后台解码：等交付代数变了再画，别每帧重排。
        let (gen, busy) = match self.renderer.as_ref() {
            Some(r) => (r.img_gen(), r.img_busy()),
            None => (0, false),
        };
        if let Some((wk, wg)) = self.flip.as_ref().and_then(|f| f.wait) {
            if wk == info.key && wg == gen && busy {
                return;
            }
        }
        let tex = match self.render_chapter_page_tex(ctx, &info, w_px, h_px, scale, lazy) {
            Some(t) => t,
            None => {
                let gen = self.renderer.as_ref().map(|r| r.img_gen()).unwrap_or(0);
                if let Some(f) = &mut self.flip {
                    f.wait = Some((info.key, gen));
                }
                ctx.request_repaint();
                return;
            }
        };
        self.put_cache(info.key, tex.clone());
        if let Some(f) = &mut self.flip {
            f.tex = Some(tex);
        }
    }

    /// 记下「这一页已经下发给预载线程」：表按先进先出裁剪，长时间连翻也不会无限增长
    /// （超出的旧条目直接丢，成品回来时找不到记录就丢弃，只浪费一次后台绘制）。
    fn push_slot(&mut self, key: u64) {
        const MAX_SLOTS: usize = 32;
        if self.prefetch_slots.len() >= MAX_SLOTS {
            self.prefetch_slots.remove(0);
        }
        self.prefetch_slots.push(key);
    }

    /// 把预载线程画好的页收上来：上传成纹理放进 `page_cache`。
    /// 键对不上的（主题 / 字号 / 划线已经变了）直接丢弃——缓存键自带这些参数，
    /// 过期成品即使落位也不会被命中，白占一个位置，所以干脆不落。
    fn collect_prefetched(&mut self, ctx: &egui::Context) -> bool {
        // 每帧多收几张：快速连翻时成品会成批回来，一帧只收两张的话
        // 缓存一直填不满，下一页还是得现场画。上传一张约 1-3ms，收四张也在帧预算内。
        const PER_CALL: usize = 4;
        let mut got = false;
        for _ in 0..PER_CALL {
            let d = match self.prefetcher.as_ref() {
                Some(p) => match p.take_one() {
                    Some(d) => d,
                    None => break,
                },
                None => break,
            };
            if let Some(p) = &mut self.prefetcher {
                p.release(d.key);
            }
            let pos = match self.prefetch_slots.iter().position(|k| *k == d.key) {
                Some(p) => p,
                None => continue,
            };
            self.prefetch_slots.remove(pos);
            // 只丢弃「离当前页已经远到用不上」的成品，别花时间上传。
            // 上传一张整屏纹理要 1-3ms，快速连翻时把这种旧页丢掉，帧预算才留给
            // 真正要显示的那几张。
            // 判据用「距离」而不是「翻过去了」：往回连翻时，比当前页更小的页号
            // 正是马上要显示的那几页，按「已翻过去」判就会把要用的纹理丢掉，
            // 翻到那儿又得现场画——这就是快翻仍有停顿的另一种来源。
            // 邻章边界页（page 为哨兵值）只按章号判，不受距离限制。
            let (ch, pg) = match self.reader.as_ref() {
                Some(r) => (r.chapter, r.page),
                None => continue,
            };
            if d.chapter != ch {
                if (d.chapter as i64 - ch as i64).abs() > 1 {
                    continue;
                }
            } else if d.page != usize::MAX && (d.page as i64 - pg as i64).abs() > 4 {
                // 阈值比预载窗口（±3 页）多留一页：快速连翻时在途任务会晚几帧到，
                // 落在窗口外的成品对下一次翻页没有用，收下来只会把缓存里
                // 真正要显示的那几页挤掉，白占一次整屏纹理上传。
                continue;
            }
            // 这一页已经在缓存里：不必再传一次纹理。
            if self.cached_page(d.key).is_some() {
                continue;
            }
            let pm = match d.pm {
                Some(pm) => pm,
                None => {
                    // 工作线程兜住了一次 panic：这一页不再排队，等 UI 线程现场画。
                    if self.prefetch_fail.len() < 32 {
                        self.prefetch_fail.push(d.key);
                    }
                    continue;
                }
            };
            let img = egui::ColorImage::from_rgba_premultiplied(
                [pm.width() as usize, pm.height() as usize],
                pm.data(),
            );
            let name = format!(
                "page_{}",
                FLIP_TEX_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            );
            let tex = ctx.load_texture(name, img, egui::TextureOptions::LINEAR);
            self.put_cache(d.key, tex);
            got = true;
        }
        got
    }

    /// 下发一页的预载任务（相对当前页偏移 `delta`，`prio` 越小越先画）。
    /// 已在缓存 / 已在后台队列 / 后台画崩过的页都不重复下发，返回是否真的入队。
    fn submit_page_job(
        &mut self,
        delta: i32,
        prio: u8,
        w_px: f32,
        h_px: f32,
        ppp: f32,
        theme_key: u16,
    ) -> bool {
        let (top, range, key, hl) = {
            let r = match self.reader.as_ref() {
                Some(r) => r,
                None => return false,
            };
            if r.sel.is_some() {
                return false;
            }
            let target = r.page as i32 + delta;
            if target < 0 || target as usize >= r.page_count() {
                return false;
            }
            let (top, range) = match r.page_frame(target as usize) {
                Some(v) => v,
                None => return false,
            };
            let hl = self.notes.ranges(&self.cur_key, r.chapter);
            let key = page_key(r, top, None, theme_key, &hl, ppp);
            (top, range, key, hl)
        };
        // 同一页已经在缓存里，不必再画一遍。
        if self.cached_page(key).is_some() {
            return false;
        }
        // 已经在后台队列里：不重复下发，等成品回来。
        if self
            .prefetcher
            .as_ref()
            .is_some_and(|p| p.queued.contains(&key))
        {
            return false;
        }
        // 这一页在后台画崩过：不再排队，交给 UI 线程现场绘制兜底。
        if self.prefetch_fail.contains(&key) {
            return false;
        }
        let (lines, pad_x, path, base) = {
            let r = match self.reader.as_ref() {
                Some(r) => r,
                None => return false,
            };
            let (a, b) = match range {
                Some(v) => v,
                None => r.layout.visible_range(top, top + r.h),
            };
            let lines = crate::render::prefetch::slice_lines(&r.layout.lines, a, b);
            let base = crate::epub::container::dir_of(
                r.book
                    .chapters
                    .get(r.chapter)
                    .map(|c| c.name.as_str())
                    .unwrap_or(""),
            );
            (lines, r.layout.pad_x, r.book.path.clone(), base)
        };
        let (chapter, page) = match self.reader.as_ref() {
            Some(r) => (r.chapter, (r.page as i32 + delta) as usize),
            None => return false,
        };
        let view = match self.prefetch_view.as_ref() {
            Some((c, v)) if *c == chapter => v.clone(),
            _ => {
                let v = match self.reader.as_ref() {
                    Some(r) => std::sync::Arc::new(r.view.clone()),
                    None => return false,
                };
                self.prefetch_view = Some((chapter, v.clone()));
                v
            }
        };
        let job = crate::render::prefetch::PageJob {
            key,
            path,
            base,
            chapter,
            page,
            theme: self.settings.theme(),
            width: w_px.max(1.0) as u32,
            height: h_px.max(1.0) as u32,
            scroll: top,
            scale: ppp,
            size: self.settings.size,
            view,
            lines,
            pad_x,
            highlights: hl,
        };
        let ok = match &mut self.prefetcher {
            Some(p) => p.submit(job, prio),
            None => false,
        };
        if ok {
            self.push_slot(key);
        }
        ok
    }

    /// 诊断：`SUMIRE_MEM=1` 时每 2 秒打印一次内存构成。
    /// 堆占用来自全局计数分配器；纹理占用按分辨率反算——那部分在显存里，
    /// 堆计数器看不到，只能单独记账。
    pub(crate) fn mem_report(&mut self) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static LAST: AtomicU64 = AtomicU64::new(0);
        let now = self.ctx.input(|i| i.time);
        let last = LAST.load(Ordering::Relaxed) as f64 / 1000.0;
        if last != 0.0 && now - last < 2.0 {
            return;
        }
        LAST.store((now * 1000.0) as u64, Ordering::Relaxed);
        // egui 是响应式的：没有输入就没有帧，采样也就停了。诊断期间每 2 秒自唤醒一次。
        self.ctx.request_repaint_after(std::time::Duration::from_secs(2));
        let tex_mb = |t: &egui::TextureHandle| {
            let s = t.resolution();
            (s[0] * s[1] * 4) as f64 / (1 << 20) as f64
        };
        let (heap, peak) = crate::mem_heap();
        let img = self
            .renderer
            .as_ref()
            .map(|r| r.store.usage())
            .unwrap_or((0, 0));
        let pages: f64 = self.page_cache.iter().map(|(_, t)| tex_mb(t)).sum();
        let canvas = self.canvas.as_ref().map(tex_mb).unwrap_or(0.0);
        let covers: f64 = self
            .covers
            .values()
            .filter_map(|(_, c)| c.as_ref())
            .map(tex_mb)
            .sum();
        let theme: f64 = self
            .theme_tex
            .iter()
            .filter_map(|c| c.as_ref())
            .map(tex_mb)
            .sum();
        eprintln!(
            "mem: heap {:.1}MB (峰 {:.1}MB) | 插图 {:.1}MB/{} | 页缓存 {:.1}MB/{} | 画布 {:.1}MB | 封面 {:.1}MB/{} | 主题图 {:.1}MB",
            heap as f64 / (1 << 20) as f64,
            peak as f64 / (1 << 20) as f64,
            img.0 as f64 / (1 << 20) as f64,
            img.1,
            pages,
            self.page_cache.len(),
            canvas,
            covers,
            self.covers.len(),
            theme,
        );
    }

    /// 空闲帧预渲染邻页：翻页起手 / 落位直接复用缓存纹理，动画不再掉帧。
    /// 拖动翻页期间也继续补页：手指在屏上时下一帧就可能要翻，停手才补就晚了。
    /// 页面本身交给预载线程画，UI 线程每帧只下发任务 + 回收一两张成品纹理。
    #[allow(unused_assignments)]
    pub(crate) fn prefetch_pages(&mut self) {
        let tp0 = std::time::Instant::now();
        let mut t_pages = std::time::Duration::ZERO;
        let mut t_chapter = std::time::Duration::ZERO;
        let mut t_imgs = std::time::Duration::ZERO;
        if self.show_settings || self.show_search || self.exit_anim.is_some() {
            return;
        }
        let rect = match self.canvas_rect {
            Some(r) => r,
            None => return,
        };
        let z = self.ui_zoom();
        let ppp = self.ctx.pixels_per_point() / z;
        let w_px = (rect.width() * z).round().max(1.0);
        let h_px = (rect.height() * z).round().max(1.0);
        let theme_key = self.settings.theme_key();
        let ctx = self.ctx.clone();
        // 后台解好的插图先收进来；交付代数一变（或后台已无待解图）就重试缺图页
        // （翻页手势里正在等图的那一页由代数 / 忙碌状态自动放行）。
        let (gen, busy) = match self.renderer.as_mut() {
            Some(r) => {
                r.poll_images();
                (r.img_gen(), r.img_busy())
            }
            None => return,
        };
        if gen != self.prefetch_gen || !busy {
            self.prefetch_gen = gen;
            if !self.prefetch_wait.is_empty() {
                self.prefetch_wait.clear();
                self.ctx.request_repaint();
            }
        }
        // 后台还在解图：空闲时已经不再满帧重画，也就没人来收这些图。
        // 用 50ms 的低频续帧守着，图一落地（代数变化）下一帧就把邻页补画好，
        // 翻过去时才不用现场等图；图全收齐、也没人等着，就彻底停下来。
        if busy {
            self.ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        // 预载线程画好的页先落盘成纹理（每帧最多两张，上传本身也要占点时间）。
        if self.collect_prefetched(&ctx) {
            self.ctx.request_repaint();
        }
        // 手指正压在屏上拖动 / 翻页动画正在播：这些帧也照常下发预载任务。
        // 下发只是「拷一页行数据 + 入队」，UI 线程几乎不花时间，整页绘制在后台做；
        // 停手才补任务的话，快速连翻时下一页永远等不到成品，翻到的时候只能现场
        // 同步画一遍——点按翻页慢、彩图页要「加载一下」正是这么来的。
        // 只有「邻章预载 / 邻章排版」这类要现场解析正文的重活才在拖动中让路。
        let dragging = self.flip.as_ref().is_some_and(|f| f.release.is_none())
            || self.v_drag.is_some();
        // 当前章前后几页的插图一次排进解码队列（缓存键去重，重复调用近乎零成本）。
        // 这一步在 UI 线程上只做「找图源 + 入队」，读 zip 与解码都在后台线程，
        // 因此动画期间也照排：连续彩页翻页时才不会临时等图。
        if self.prewarm_local_images(ppp) {
            self.ctx.request_repaint();
        }
        let now = self.ctx.input(|i| i.time);
        // 排版参数还在改：拖动期间一个字节都不重排（样式 2.7ms + 重排 0.5ms 逐帧
        // 做会吃掉跟手感），停手 `TYPO_SETTLE` 之后一次性应用。
        // 这段期间也先不下发预载任务：旧排版画出来的页一应用就全作废。
        if self.typo_pending {
            if now - self.typo_at < TYPO_SETTLE {
                self.ctx
                    .request_repaint_after(std::time::Duration::from_millis(16));
                return;
            }
            self.commit_read_style(now);
        }
        // 排版参数正在被拖动改动：这一段只保证「当前页」用最新参数画出来。
        // 排版代数每帧都变，邻页任务下发出去立刻作废——后台线程会被一堆废任务
        // 占满，真正要显示的这一页反而排在最后。停手 `TYPO_SETTLE` 之后才恢复正常的多页预载。
        if self.typo_dirty {
            if now - self.typo_at < TYPO_SETTLE {
                if self.submit_page_job(0, 0, w_px, h_px, ppp, theme_key) {
                    self.prefetch_last = now;
                }
                // 后台画一页要 50~100ms，续帧只用来把成品收上来；滑条跟手不受影响。
                self.ctx
                    .request_repaint_after(std::time::Duration::from_millis(16));
                return;
            }
            self.typo_dirty = false;
            // 停手：把当前页按最新排版排到最高优先级，画好即替换画布。
            // 邻页预载里没有 delta 0，不在这里显式排一页的话，
            // 画布只能等 `TYPO_DEFER` 到期后同步兜底重绘。
            if self.submit_page_job(0, 0, w_px, h_px, ppp, theme_key) {
                self.prefetch_last = now;
            }
            self.ctx.request_repaint();
        }
        // 邻页任务按「翻页方向优先」排优先级：往回翻时 -1 页就是下一张要显示的，
        // 它必须排在最前；不按方向排序的话，快速回翻会一直等着「前方」那几页
        // 画完，真正要露出的彩页反而排在后面——翻到 11 页往回滚还看到加载动作，
        // 就是这么来的。
        // 窗口按缓存页数定：停手时 ±3 页（工作线程画一页彩页要 100ms 上下，
        // 快速连翻三下就到头了）；拖动中只排最近两页——来回拖时后台成品太多，
        // 会把你马上要用的那页挤出缓存，UI 线程也得不停回收纹理，帧时间就抖。
        let win = if dragging { 2 } else { 3 };
        let mut deltas: Vec<i32> = Vec::with_capacity((win * 2) as usize);
        let (ahead, back) = if self.nav_dir >= 0 { (1, -1) } else { (-1, 1) };
        for d in 1..=win {
            deltas.push(ahead * d);
        }
        for d in 1..=win {
            deltas.push(back * d);
        }
        let mut submitted = 0;
        for (rank, delta) in deltas.into_iter().enumerate() {
            // 优先级 = 在「下一张要显示」的顺序里的名次：1 最近，越大越远。
            let prio = (rank as u8) + 1;
            if self.submit_page_job(delta, prio, w_px, h_px, ppp, theme_key) {
                submitted += 1;
            }
        }
        t_pages = tp0.elapsed();
        if submitted > 0 {
            self.prefetch_last = now;
            if std::env::var_os("SUMIRE_TRACE").is_some() {
                eprintln!(
                    "prefetch: pages={:.1}ms（下发 {} 页）",
                    t_pages.as_secs_f64() * 1000.0,
                    submitted
                );
            }
            self.ctx.request_repaint();
        }
        // 临近章末 / 章首时把相邻章也预载好（读正文 + 探图 + 排版），
        // 真正跨章翻页时 `load_chapter` 直接接管版面，不再同步解析排版。
        // 触发窗口放宽到 4 页：快速连翻时留给「解析 + 排版」的时间只有几帧，
        // 等剩 2 页才开始，跨章那一下还是得现场排版。
        // 有选区 / 笔记编辑时画布键与缓存键对不上，先不做邻章纹理预渲染。
        let (near_end, near_start, sel_busy) = match &self.reader {
            Some(r) => (
                r.page + 4 >= r.page_count(),
                r.page <= 3,
                r.press.is_some() || r.sel.is_some(),
            ),
            None => return,
        };
        if sel_busy || self.note_edit.is_some() {
            return;
        }
        // 手指还压在屏上拖动：跟手动画优先，重活让路（松手后的帧马上会补上）。
        if dragging {
            return;
        }
        let mut loaded = false;
        if let Some(r) = &mut self.reader {
            if near_end && r.preload_neighbor(1) {
                loaded = true;
            }
            if near_start && r.preload_neighbor(-1) {
                loaded = true;
            }
        }
        if near_end {
            loaded |= self.prefetch_chapter_tex(&ctx, 1, w_px, h_px, ppp);
        }
        if near_start {
            loaded |= self.prefetch_chapter_tex(&ctx, -1, w_px, h_px, ppp);
        }
        t_chapter = tp0.elapsed();
        // 邻章首 / 末几页的插图也提前解码：彩页往往整章都是大图，
        // 跨章翻过去时再逐页解码就会一卡一卡。
        // 往回翻的彩页常常就在本章开头，窗口提前到第 7 页：等翻到第 1 页才排，
        // 前几页早已翻过去了，解码根本赶不上。
        let warm_prev = near_start || self.reader.as_ref().is_some_and(|r| r.page <= 6);
        if near_end {
            loaded |= self.prewarm_chapter_images(1, ppp);
        }
        if warm_prev {
            loaded |= self.prewarm_chapter_images(-1, ppp);
        }
        t_imgs = tp0.elapsed();
        if std::env::var_os("SUMIRE_TRACE").is_some() {
            let total = tp0.elapsed();
            if total.as_millis() >= 15 {
                eprintln!(
                    "prefetch: pages={:.1} chapter={:.1} imgs={:.1} total={:.1}ms",
                    t_pages.as_secs_f64() * 1000.0,
                    (t_chapter - t_pages).as_secs_f64() * 1000.0,
                    (t_imgs - t_chapter).as_secs_f64() * 1000.0,
                    total.as_secs_f64() * 1000.0
                );
            }
        }
        if loaded {
            self.ctx.request_repaint();
        }
    }

    /// 跟手翻页的绘制：滑动样式左右平移，仿真样式从拖动方向卷起。
    fn paint_flip(&self, ui: &egui::Ui, rect: Rect, dir: i8, fx: f32, uv: Rect, tint: Color32) {
        let cur = match &self.canvas {
            Some(t) => t,
            None => return,
        };
        let neighbor = self.flip.as_ref().and_then(|f| f.tex.as_ref());
        let th = self.settings.theme();
        let clip = rect.intersect(ui.clip_rect());
        let p = ui.painter().with_clip_rect(clip);
        let w = rect.width().max(1.0);
        // 邻页纹理还没画好（后台解码插图未落地等）：先原地铺当前页，别露空白纸色。
        // 之前缺邻页时用纸色填底，翻页动画期间整屏闪白，现在等纹理到位下一帧再翻。
        let neighbor = match neighbor {
            Some(t) => t,
            None => {
                p.image(cur.id(), rect, uv, tint);
                return;
            }
        };
        // 邻页纹理尺寸与当前页可能差一两个像素（页脚行数、边距不同）：各自按自身
        // 纹素尺寸反算显示矩形。差得多才退回拉伸；差一像素也拉伸的话，光栅化
        // 认不出 1:1 映射，整页退化成逐像素双线性采样，一帧要多花上百毫秒。
        let unit = 1.0 / ui.ctx().pixels_per_point().max(1.0);
        let fit_rect = |t: &egui::TextureHandle| {
            let sz = t.resolution();
            let (pw, ph) = (sz[0] as f32 * unit, sz[1] as f32 * unit);
            if (pw - rect.width()).abs() < 1.0 && (ph - rect.height()).abs() < 1.0 {
                Rect::from_min_size(rect.min, vec2(pw, ph))
            } else {
                rect
            }
        };
        if self.settings.anim == 0 {
            // 滑动：当前页跟着手指平移，邻页从另一侧贴上来。
            // 位移贴到物理像素网格再画：分数位移会让整页采样落在两个纹素之间，
            // 一帧要从「整行拷纹素」退化成逐像素插值（低端机上就是 5～10 倍开销），
            // 而且动画全程文字都被半像素采样糊掉。一像素的量化在滑动中看不出来。
            let fx = (fx / unit).round() * unit;
            let nx = if dir > 0 { fx + w } else { fx - w };
            p.image(
                neighbor.id(),
                fit_rect(neighbor).translate(vec2(nx, 0.0)),
                uv,
                Color32::WHITE,
            );
            p.image(cur.id(), rect.translate(vec2(fx, 0.0)), uv, tint);
            return;
        }
        // 仿真：1:1 复刻 android-pagecurl-master。原库把页面矩形平移到「卷起点」、
        // 按卷起方向旋转，再按扫描线切成 10 段沿圆柱半周卷起来；默认正交投影下
        // `z` 不参与屏幕坐标，这套 3D 网格正好摊成一张 2D 三角带，直接交给本项目的
        // CPU 光栅化后端。手势进度 `fx` 换算成指针位置，再按原库的
        // `updateCurlPos` / `setCurlPos` 反算卷起点、方向与半径。
        let prog = ((-(dir as f32) * fx) / w).clamp(0.0, 1.0);
        let apex = self.flip.as_ref().map_or(0.5, |f| f.apex);
        let h = rect.height().max(1.0);
        // 底下那张平铺的页：往后翻时露出来的是下一页，往回翻时卷的是上一页、
        // 底下铺的是当前页（与原库 startCurl 的网格分配一致）。
        let (ctex, ctint) = if dir > 0 {
            p.add(egui::Shape::mesh(crate::flip::flat_page(
                neighbor.id(),
                fit_rect(neighbor),
                uv,
                Color32::WHITE,
            )));
            (cur.id(), tint)
        } else {
            p.image(cur.id(), rect, uv, tint);
            (neighbor.id(), Color32::WHITE)
        };
        // 纸背背着光，夜间压得更狠一点。
        let back_tint = if th.dark {
            Color32::from_rgb(140, 140, 150)
        } else {
            Color32::from_rgb(226, 218, 203)
        };
        let sign = if dir > 0 {
            crate::flip::CURL_RIGHT
        } else {
            crate::flip::CURL_LEFT
        };
        let edge_x = if dir > 0 { rect.right() } else { rect.left() };
        let start = pos2(edge_x, rect.top() + apex * h);
        let pointer = pos2(edge_x - (dir as f32) * prog * w, start.y);
        let (cpos, cdir, radius) = crate::flip::curl_params(rect, sign, start, pointer)
            .unwrap_or((rect.center(), vec2(0.0, 0.0), 0.0));
        let g = crate::flip::curl_frame(rect, cpos, cdir, radius, ctex, uv, ctint, back_tint);
        p.add(egui::Shape::mesh(g.drop));
        p.add(egui::Shape::mesh(g.front));
        p.add(egui::Shape::mesh(g.back));
        p.add(egui::Shape::mesh(g.self_shadow));
    }

    fn apply_gesture(&mut self, g: Option<reader::Gesture>, t: f64) {
        use reader::Gesture;
        match g {
            Some(Gesture::Tap(Zone::Left)) | Some(Gesture::SwipeRight) => {
                self.turn_page(false, t);
            }
            Some(Gesture::Tap(Zone::Right)) | Some(Gesture::SwipeLeft) => {
                self.turn_page(true, t);
            }
            Some(Gesture::Tap(Zone::Middle)) => {
                self.bars_hidden = !self.bars_hidden;
            }
            Some(Gesture::SwipeUp) => {
                if self.settings.swipe_back {
                    self.begin_close(t);
                }
            }
            Some(Gesture::SwipeDown) => {
                self.toggle_mark_here(t);
            }
            None => {}
        }
    }

    /// 播放画布上滑淡出动画（上拉返回书架），动画结束后再返回书架。
    fn begin_close(&mut self, t: f64) {
        if self.exit_anim.is_none() {
            // 从上一次拖拽的橡皮筋位移接续上滑，避免起手位置跳变。
            self.exit_from = self
                .v_anim
                .take()
                .map(|(from, _)| rubber(from))
                .unwrap_or(0.0)
                .min(0.0);
            self.exit_anim = Some(t);
        }
    }

    /// 阅读面板里改完字号/行距后统一生效：重建排版样式并触发重排。
    fn apply_read_style(&mut self) {
        self.mark_read_style();
    }

    /// 排版参数变了：只记账，等停手后一次性应用。
    /// 拖滑条时字号每帧都在变，样式重建 2.7ms + 重排 0.5ms 逐帧做会吃掉跟手感，
    /// 而这段排版结果本来就来不及显示（新页由后台画），逐帧重排纯属白做。
    fn mark_read_style(&mut self) {
        self.typo_pending = true;
        self.typo_at = self.ctx.input(|i| i.time);
        // 停手之后多半不会再有人触发重绘，得自己约一帧来应用参数。
        self.ctx
            .request_repaint_after(std::time::Duration::from_secs_f64(TYPO_SETTLE));
    }

    /// 停手：按最新参数重建样式、重排，并让旧排版的后台任务作废。
    fn commit_read_style(&mut self, now: f64) {
        self.typo_pending = false;
        if let Some(renderer) = &mut self.renderer {
            let styles = renderer.build_styles(self.settings.size);
            if let Some(r) = &mut self.reader {
                r.zone = self.settings.zone;
                r.apply_typography(
                    styles,
                    self.settings.spacing,
                    self.settings.para_gap,
                    self.settings.pad_x,
                    self.settings.pad_y,
                    self.settings.indent.round() as usize,
                );
            }
        }
        // 排版一变，后台按旧排版画的页全部作废（缓存键带排版代数，永不命中）：
        // 在途任务与视图快照清掉，别让后台线程接着画没人要的页。
        self.prefetch_slots.clear();
        self.prefetch_view = None;
        // 旧代数的纹理也不再可能被命中，清空，别白占显存。
        self.page_cache.clear();
        self.typo_dirty = true;
        self.typo_at = now;
        self.ctx.request_repaint();
        // 画布纹理保留：新排版的页由后台线程画好放进缓存，下一帧命中即替换。
        // 这期间 UI 线程不再现场重绘整页（实测一页 60~90ms，每帧都画必卡）。
    }

    fn close_book(&mut self) {
        self.persist();
        self.reader = None;
        self.canvas = None;
        self.canvas_key = None;
        self.sidebar = false;
        self.bars_hidden = false;
        self.show_search = false;
        self.menu = None;
        self.zoom = None;
        self.note_edit = None;
        self.note_pos = None;
        self.note_peek = None;
        self.aside_pop = None;
        self.anim = None;
        self.show_panel = false;
        self.exit_anim = None;
        self.mark_anim = None;
        self.toast = None;
        self.v_drag = None;
        self.v_anim = None;
        self.exit_from = 0.0;
        self.lib = crate::library::Library::scan();
    }

    fn toggle_mark_here(&mut self, t: f64) {
        let (ch, off, page) = match &self.reader {
            Some(r) => (r.chapter, r.top_offset(), r.page_offsets()),
            None => return,
        };
        let key = self.cur_key.clone();
        let near = self
            .marks
            .list(&key)
            .iter()
            .find(|m| m.chapter == ch && (m.offset as isize - off as isize).abs() <= 8)
            .map(|m| m.offset)
            .or_else(|| {
                // 当前页已有书签（哪怕加在页内别处），再次下拉即取消该页书签。
                self.marks
                    .list(&key)
                    .iter()
                    .find(|m| {
                        m.chapter == ch && m.offset >= page.0 && m.offset <= page.1.max(page.0)
                    })
                    .map(|m| m.offset)
            });
        match near {
            Some(o) => {
                self.marks.remove(&key, ch, o);
                self.mark_anim = Some((false, t));
            }
            None => {
                let label = self
                    .reader
                    .as_ref()
                    .map(|r| mark_label(r, off))
                    .unwrap_or_default();
                self.marks.add(&key, ch, off, label);
                self.mark_anim = Some((true, t));
            }
        }
    }

    /// 写系统剪贴板：桌面走 egui（arboard）；安卓上 egui-winit 只有应用内兜底字符串，
    /// 额外通过 JNI 写系统剪贴板，别的应用才粘得到。
    fn clip_set(&self, ctx: &egui::Context, text: &str) {
        ctx.copy_text(text.to_string());
        #[cfg(target_os = "android")]
        {
            crate::platform::clip::set_text(text);
        }
    }

    /// 读系统剪贴板（搜索框长按 / 右键菜单里的「粘贴」用）。
    fn clip_get(&mut self) -> Option<String> {
        #[cfg(target_os = "android")]
        {
            crate::platform::clip::get_text()
        }
        #[cfg(not(target_os = "android"))]
        {
            self.state.as_mut().and_then(|s| s.clipboard_text())
        }
    }

    /// 搜索框长按 / 右键菜单的动作：0 粘贴 1 复制 2 剪切 3 全选 4 清空。
    /// `sel` 是按下菜单那一刻的字符选区（`None` 表示没有光标状态，按「末尾」处理）。
    fn search_edit_act(
        &mut self,
        ctx: &egui::Context,
        edit_id: egui::Id,
        act: u8,
        sel: Option<(usize, usize)>,
    ) {
        use egui::text::{CCursor, CCursorRange};
        let byte_of = |s: &str, ci: usize| -> usize {
            s.char_indices().nth(ci).map(|(b, _)| b).unwrap_or(s.len())
        };
        let mut st = egui::text_edit::TextEditState::load(ctx, edit_id).unwrap_or_default();
        let n = self.search_q.chars().count();
        let (a, b) = sel.unwrap_or((n, n));
        let (a, b) = (a.min(n), b.min(n));
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        let ba = byte_of(&self.search_q, a);
        let bb = byte_of(&self.search_q, b);
        let now = ctx.input(|i| i.time);
        match act {
            // 粘贴：替换选区；单行搜索框把换行折成空格。
            0 => {
                let Some(raw) = self.clip_get() else {
                    self.toast = Some(("剪贴板里没有文字".to_string(), now));
                    return;
                };
                let ins: String = raw
                    .chars()
                    .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
                    .collect();
                self.search_q.replace_range(ba..bb, &ins);
                let caret = a + ins.chars().count();
                st.cursor
                    .set_char_range(Some(CCursorRange::one(CCursor::new(caret))));
                st.store(ctx, edit_id);
                ctx.memory_mut(|m| m.request_focus(edit_id));
                self.search_dirty = true;
            }
            // 复制选中文字
            1 => {
                if let Some(s) = self.search_q.get(ba..bb) {
                    let s = s.to_string();
                    self.clip_set(ctx, &s);
                    self.toast = Some(("已复制".to_string(), now));
                }
            }
            // 剪切选中文字
            2 => {
                if let Some(s) = self.search_q.get(ba..bb) {
                    let s = s.to_string();
                    self.clip_set(ctx, &s);
                    self.search_q.replace_range(ba..bb, "");
                    st.cursor
                        .set_char_range(Some(CCursorRange::one(CCursor::new(a))));
                    st.store(ctx, edit_id);
                    ctx.memory_mut(|m| m.request_focus(edit_id));
                    self.search_dirty = true;
                }
            }
            // 全选
            3 => {
                st.cursor
                    .set_char_range(Some(CCursorRange::select_all_str(&self.search_q)));
                st.store(ctx, edit_id);
                ctx.memory_mut(|m| m.request_focus(edit_id));
            }
            // 清空
            4 => {
                self.search_q.clear();
                st.cursor
                    .set_char_range(Some(CCursorRange::one(CCursor::new(0))));
                st.store(ctx, edit_id);
                ctx.memory_mut(|m| m.request_focus(edit_id));
                self.search_dirty = true;
            }
            _ => {}
        }
    }

    fn search_window(&mut self, ctx: &egui::Context) {
        if !self.show_search {
            self.search_menu = None;
            return;
        }
        let chapter = self.reader.as_ref().map(|r| r.chapter);
        if self.search_dirty || self.search_ch != chapter {
            self.search_hits = match &self.reader {
                Some(r) => r.find(&self.search_q),
                None => Vec::new(),
            };
            self.search_ch = chapter;
            self.search_dirty = false;
            self.search_idx = 0;
        }
        let mut open = true;
        let mut jump: Option<usize> = None;
        let mut step: i32 = 0;
        egui::Window::new("搜索")
            .order(egui::Order::Foreground)
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let out = egui::TextEdit::singleline(&mut self.search_q)
                        .hint_text("本章内查找")
                        .desired_width(200.0)
                        .show(ui);
                    let edit_id = out.response.id;
                    let resp = out.response.response;
                    if resp.changed() {
                        self.search_dirty = true;
                    }
                    // 安卓没有 Ctrl+V：长按（触屏）或右键（桌面）弹菜单给粘贴 / 复制 / 剪切 / 全选 / 清空。
                    // egui 的 TextEdit 不自带菜单，这里自己画一个。
                    if resp.long_touched() || resp.secondary_clicked() {
                        let at = ui
                            .ctx()
                            .pointer_interact_pos()
                            .unwrap_or(resp.rect.center());
                        self.search_menu = Some(at);
                        // 长按不会像轻点那样把焦点给输入框，这里补上，粘贴完能继续打字。
                        ui.ctx().memory_mut(|m| m.request_focus(edit_id));
                    }
                    if let Some(at) = self.search_menu {
                        // 当前选区（字符下标）：有选中文字才允许复制 / 剪切。
                        let st = egui::text_edit::TextEditState::load(ui.ctx(), edit_id)
                            .unwrap_or_default();
                        let sel: Option<(usize, usize)> = st.cursor.char_range().map(|r| {
                            let rr = r.as_sorted_char_range();
                            (rr.start.0, rr.end.0)
                        });
                        let has_sel = matches!(sel, Some((a, b)) if b > a);
                        let has_text = !self.search_q.is_empty();
                        let mut act: Option<u8> = None;
                        let area = egui::Area::new(egui::Id::unique("search_edit_menu"))
                            .order(egui::Order::Foreground)
                            .fixed_pos(at)
                            .show(ui.ctx(), |ui| {
                                egui::Frame::popup(ui.style()).show(ui, |ui| {
                                    ui.set_min_width(104.0);
                                    if ui.button("粘贴").clicked() {
                                        act = Some(0);
                                    }
                                    ui.separator();
                                    if ui
                                        .add_enabled(has_sel, egui::Button::new("复制"))
                                        .clicked()
                                    {
                                        act = Some(1);
                                    }
                                    if ui
                                        .add_enabled(has_sel, egui::Button::new("剪切"))
                                        .clicked()
                                    {
                                        act = Some(2);
                                    }
                                    if ui
                                        .add_enabled(has_text, egui::Button::new("全选"))
                                        .clicked()
                                    {
                                        act = Some(3);
                                    }
                                    ui.separator();
                                    if ui
                                        .add_enabled(has_text, egui::Button::new("清空"))
                                        .clicked()
                                    {
                                        act = Some(4);
                                    }
                                });
                            });
                        let menu_rect = area.response.rect;
                        // 点到菜单外面就收起（这一下不算菜单操作）。
                        if act.is_none() && ui.input(|i| i.pointer.any_click()) {
                            let inside = ui
                                .input(|i| i.pointer.interact_pos())
                                .map(|p| menu_rect.contains(p))
                                .unwrap_or(false);
                            if !inside {
                                self.search_menu = None;
                            }
                        }
                        if let Some(a) = act {
                            self.search_menu = None;
                            self.search_edit_act(ui.ctx(), edit_id, a, sel);
                        }
                    }
                    if ui.button("上一处").clicked() {
                        step = -1;
                    }
                    if ui.button("下一处").clicked() {
                        step = 1;
                    }
                });
                ui.add_space(4.0);
                let n = self.search_hits.len();
                if self.search_q.is_empty() {
                    ui.label(RichText::new("输入关键词后回车或点「下一处」").size(11.0).weak());
                } else if n == 0 {
                    ui.label(RichText::new("本章没有匹配").size(11.0).weak());
                } else {
                    let cur = (self.search_idx + 1).min(n);
                    ui.label(
                        RichText::new(format!("第 {cur} / {n} 处"))
                            .size(11.0)
                            .weak(),
                    );
                    if self.search_idx < n {
                        let (a, b) = self.search_hits[self.search_idx];
                        let r = self.reader.as_ref().unwrap();
                        let chars = &r.view.text;
                        let s0 = a.saturating_sub(12);
                        let s1 = (b + 24).min(chars.len());
                        let preview: String = chars[s0..s1]
                            .iter()
                            .map(|&c| if c == '\n' { ' ' } else { c })
                            .collect();
                        ui.label(
                            RichText::new(format!("…{preview}…"))
                                .size(11.0)
                                .color(accent(self.th())),
                        );
                    }
                }
                if ui.input(|i| i.key_pressed(Key::Enter)) && !self.search_q.is_empty() {
                    step = 1;
                }
            });
        self.show_search = open;
        if !open {
            self.search_menu = None;
        }

        if step != 0 && !self.search_hits.is_empty() {
            let n = self.search_hits.len();
            let i = if step > 0 {
                (self.search_idx + 1) % n
            } else {
                (self.search_idx + n - 1) % n
            };
            self.search_idx = i;
            jump = Some(i);
        }
        if let Some(i) = jump {
            if let Some((a, b)) = self.search_hits.get(i).copied() {
                if let Some(r) = &mut self.reader {
                    r.sel = Some((a, b));
                    r.anchor = Some(a);
                    r.reveal(a);
                    self.canvas_key = None;
                }
            }
        }
    }

    /// 界面大小滑条：拖动期间只更新滑条自身的位置，松手后才应用缩放与重排。
    /// 否则每帧改 `zoom_factor` 会让整屏反复重排、画面疯狂闪烁。
    fn ui_scale_row(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new("界面大小").size(13.5));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut v = self.settings.ui_scale;
                let resp = ui.add_sized(
                    [ui.available_width().clamp(90.0, 190.0), 22.0],
                    egui::Slider::new(&mut v, UI_SCALE_MIN..=UI_SCALE_MAX).step_by(0.05),
                );
                if resp.dragged() || resp.is_pointer_button_down_on() {
                    self.ui_scale_dragging = true;
                    ui.ctx().request_repaint();
                } else {
                    self.ui_scale_dragging = false;
                    if (v - self.settings.ui_scale).abs() > 1e-4 {
                        self.settings.ui_scale = v;
                        changed = true;
                    }
                }
            });
        });
        changed
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let mut open = true;
        let mut changed = false;
        let mut font_changed = false;
        let mut theme_pick: Option<u8> = None;
        let mut night_pick: Option<u8> = None;
        let mut night_mode_pick: Option<bool> = None;
        let mut do_backup = false;
        let mut do_restore: Option<std::path::PathBuf> = None;
        let cur_theme = self.settings.theme;
        let cur_night = self.settings.night;
        let cur_night_mode = self.settings.night_mode;
        // 手机竖屏逻辑尺寸常见只有 320~400 × 530~700 点：原来固定 380 宽（比屏幕还宽）
        // 且整列设置项没有滚动，真机上横向纵向都会顶出屏幕。宽度按屏幕收缩，
        // 内容放进限高的纵向滚动区，窗口也不会被拖出屏幕。
        let screen = ctx.content_rect().size();
        let content_w = (screen.x - 48.0).clamp(232.0, 380.0);
        let max_h = (screen.y - 64.0).max(160.0);
        egui::Window::new("设置")
            .order(egui::Order::Foreground)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .constrain_to(ctx.content_rect())
            .show(ctx, |ui| {
                ui.set_min_width(content_w);
                ui.set_max_width(content_w);
                egui::ScrollArea::vertical()
                    .id_salt("settings_scroll")
                    .auto_shrink([false, true])
                    .max_height(max_h)
                    .show(ui, |ui| {
                ui.set_min_width(content_w);
                ui.set_max_width(content_w);
                // 安卓：没授予「所有文件访问」时，导入 / 备份 / 字体目录都用不了，给个入口手动去授权。
                if !crate::platform::perm::has_storage_permission() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(
                                "未授予「所有文件访问」权限：导入书籍、数据备份、字体目录都需要它",
                            )
                            .size(11.5)
                            .color(Color32::from_rgb(210, 120, 60)),
                        );
                        if ui.small_button("去授权").clicked() {
                            crate::platform::perm::request_storage_permission();
                        }
                    });
                    ui.separator();
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new("日间主题").size(13.5));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let mut night = cur_night_mode;
                        if ui
                            .checkbox(&mut night, RichText::new("夜间模式").size(13.5))
                            .changed()
                        {
                            night_mode_pick = Some(night);
                        }
                        let day_name = if cur_theme as usize >= theme::DAY.len() {
                            "自定义"
                        } else {
                            theme::get(cur_theme).name
                        };
                        egui::ComboBox::from_id_salt("day_theme_pick")
                            .selected_text(day_name)
                            .width((ui.available_width() - 4.0).clamp(88.0, 140.0))
                            .show_ui(ui, |ui| {
                                for (i, t) in theme::DAY.iter().enumerate() {
                                    let on = cur_theme as usize == i;
                                    if ui.selectable_label(on, t.name).clicked() {
                                        theme_pick = Some(i as u8);
                                    }
                                }
                                // 「自定义」放在原版主题之后，可自己选底色与字色。
                                let on = cur_theme as usize >= theme::DAY.len();
                                if ui.selectable_label(on, "自定义").clicked() {
                                    theme_pick = Some(theme::DAY.len() as u8);
                                }
                            });
                    });
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("夜间主题").size(13.5));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        egui::ComboBox::from_id_salt("night_theme_pick")
                            .selected_text(theme::night(cur_night).name)
                            .width((ui.available_width() - 4.0).clamp(88.0, 140.0))
                            .show_ui(ui, |ui| {
                                for (i, t) in theme::NIGHT.iter().enumerate() {
                                    let on = cur_night as usize == i;
                                    if ui.selectable_label(on, t.name).clicked() {
                                        night_pick = Some(i as u8);
                                    }
                                }
                            });
                    });
                });
                // 自定义配色只对日间主题生效（夜间主题不允许改颜色）。
                if !cur_night_mode && cur_theme as usize >= theme::DAY.len() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("底色").size(13.5));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if color_swatch(ui, &mut self.settings.custom_bg, "custom_bg") {
                                changed = true;
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("字色").size(13.5));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if color_swatch(ui, &mut self.settings.custom_fg, "custom_fg") {
                                changed = true;
                            }
                        });
                    });
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new("字体").size(13.5));
                    let cur = if self.settings.font.is_empty() {
                        "自动".to_string()
                    } else {
                        self.settings.font.clone()
                    };
                    let mut pick: Option<String> = None;
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        egui::ComboBox::from_id_salt("font_pick")
                            .selected_text(cur)
                            .width((ui.available_width() - 4.0).clamp(108.0, 200.0))
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_label(self.settings.font.is_empty(), "自动")
                                    .clicked()
                                {
                                    pick = Some(String::new());
                                }
                                egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                                    for f in &self.fonts_list {
                                        let on = self.settings.font == *f;
                                        if ui.selectable_label(on, f).clicked() {
                                            pick = Some(f.clone());
                                        }
                                    }
                                });
                            });
                    });
                    if let Some(f) = pick {
                        if f != self.settings.font {
                            self.settings.font = f;
                            font_changed = true;
                            changed = true;
                        }
                    }
                });
                // 自定义字体说明：字体文件放在用户可见的 fonts 目录下，重启后出现在上面列表里。
                let font_dir = crate::settings::user_fonts_dir();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("把 .ttf / .otf / .ttc 放进 fonts 文件夹即可选用；选中后只用这一款字体")
                            .size(11.0)
                            .weak(),
                    );
                    if ui.small_button("复制路径").clicked() {
                        // 安卓上是 /storage/emulated/0/sumire-epub-rs/fonts，文件管理器里能直接打开；
                        // 应用私有目录在手机上不 root 进不去。
                        ctx.copy_text(font_dir.to_string_lossy().to_string());
                        self.toast = Some((
                            format!("字体目录已复制：{}", font_dir.display()),
                            ctx.input(|i| i.time),
                        ));
                    }
                });
                // 直接把真实路径显示出来（安卓上太长，单独一行可换行）。
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("字体目录：{}", font_dir.display()))
                            .size(10.5)
                            .weak(),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
                changed |= slider_row(
                    ui,
                    "字号",
                    &mut self.settings.size,
                    FONT_SIZE_MIN..=FONT_SIZE_MAX,
                    1.0,
                );
                // 排版组：预设（粗调）在前，四项细调在后，和阅读页底部面板的分组顺序一致。
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new("排版预设").size(13.5));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let cur = self.settings.preset_index();
                        // 右到左布局会把控件倒着排，反序迭代让按钮从左到右仍是紧凑/标准/宽松。
                        for (i, ps) in TYPO_PRESETS.iter().enumerate().rev() {
                            let on = cur == Some(i);
                            if ui
                                .selectable_label(on, RichText::new(ps.name).size(13.0))
                                .clicked()
                                && !on
                            {
                                self.settings.apply_preset(i);
                                changed = true;
                            }
                        }
                    });
                });
                let mut typo = false;
                typo |= typo_slider_row(
                    ui,
                    "行距",
                    &mut self.settings.spacing,
                    SPACING_MIN..=SPACING_MAX,
                    0.05,
                    spacing_label,
                );
                typo |= typo_slider_row(
                    ui,
                    "段距",
                    &mut self.settings.para_gap,
                    PARA_GAP_MIN..=PARA_GAP_MAX,
                    0.1,
                    |v| format!("{v:.1}"),
                );
                typo |= typo_slider_row(
                    ui,
                    "首行缩进",
                    &mut self.settings.indent,
                    INDENT_MIN..=INDENT_MAX,
                    1.0,
                    |v| format!("{} 字", v.round() as i32),
                );
                typo |= typo_slider_row(
                    ui,
                    "上下边距",
                    &mut self.settings.pad_y,
                    PAD_Y_MIN..=PAD_Y_MAX,
                    PAD_STEP as f64,
                    |v| format!("{} px", v.round() as i32),
                );
                typo |= typo_slider_row(
                    ui,
                    "左右边距",
                    &mut self.settings.pad_x,
                    PAD_X_MIN..=PAD_X_MAX,
                    PAD_STEP as f64,
                    |v| format!("{} px", v.round() as i32),
                );
                if typo {
                    // 手动动过任一项就归入「自定义」，面板上的高亮才不会两头不亮。
                    self.settings.mark_typo_custom();
                    changed = true;
                }
                changed |= slider_row_pct(
                    ui,
                    "翻页热区",
                    &mut self.settings.zone,
                    ZONE_MIN..=ZONE_MAX,
                    0.01,
                    0,
                );
                changed |= self.ui_scale_row(ui);
                ui.separator();
                let mut back = self.settings.swipe_back;
                if ui
                    .checkbox(&mut back, RichText::new("上滑手势返回书架").size(13.5))
                    .changed()
                {
                    self.settings.swipe_back = back;
                    changed = true;
                }
                ui.separator();
                // 数据备份：设置 / 进度 / 书签 / 笔记 / 书库清单 / 封面 / 字体。
                // 书本体不在备份里——导入不拷贝，书一直在用户自己的目录中。
                ui.horizontal(|ui| {
                    ui.label(RichText::new("数据备份").size(13.5));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("立即备份").clicked() {
                            do_backup = true;
                        }
                    });
                });
                // 目录列表缓存一次就够：设置窗口开着时不该每帧读盘。
                if self.backups.is_none() {
                    self.backups = Some(crate::settings::backups());
                }
                let list = self.backups.clone().unwrap_or_default();
                if list.is_empty() {
                    ui.label(RichText::new("还没有备份").size(11.0).weak());
                } else {
                    egui::ScrollArea::vertical().max_height(104.0).show(ui, |ui| {
                        for (name, dir) in &list {
                            ui.horizontal(|ui| {
                                let when = name
                                    .parse::<u64>()
                                    .map(date_text)
                                    .unwrap_or_else(|_| name.clone());
                                ui.label(RichText::new(when).size(12.0));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.small_button("还原").clicked() {
                                        do_restore = Some(dir.clone());
                                    }
                                });
                            });
                        }
                    });
                }
                let backup_dir = crate::settings::backup_root();
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "备份目录：{}",
                                backup_dir.to_string_lossy()
                            ))
                            .size(10.5)
                            .weak(),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                    if ui.small_button("复制").clicked() {
                        ctx.copy_text(backup_dir.to_string_lossy().to_string());
                        self.toast = Some((
                            format!("备份目录已复制：{}", backup_dir.to_string_lossy()),
                            ctx.input(|i| i.time),
                        ));
                    }
                });
                ui.separator();
                egui::CollapsingHeader::new(RichText::new("快捷键").size(13.5)).show(ui, |ui| {
                    for (k, v) in [
                        ("← / →、PageUp / PageDown、↑ / ↓", "上一页 / 下一页"),
                        ("空格", "下一页（Shift 上一页）"),
                        ("Ctrl + C", "复制选区"),
                        ("Ctrl + F", "本章搜索"),
                        ("Ctrl + B", "添加书签（当前页 / 选区起点）"),
                        ("F11", "沉浸模式（隐藏顶底栏）"),
                        ("Esc", "取消选区 / 关闭面板"),
                        ("双击 / 三击", "选词 / 选段"),
                    ] {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(k).size(12.5).strong());
                            ui.label(RichText::new(v).size(12.5).weak());
                        });
                    }
                });
                    });
            });
        self.show_settings = open;

        if do_backup {
            match crate::settings::backup_now() {
                Ok(dir) => {
                    self.backups = None;
                    self.toast = Some((
                        format!("已备份到 {}", dir.to_string_lossy()),
                        ctx.input(|i| i.time),
                    ));
                }
                Err(e) => self.error = Some(e),
            }
        }
        if let Some(dir) = do_restore {
            match crate::settings::restore_from(&dir) {
                Ok(()) => {
                    // 还原完必须把内存里的这份设置 / 进度 / 书库也换掉，否则界面还是旧数据，
                    // 下一次保存又会把刚还原的东西覆盖回去。
                    self.backups = None;
                    self.settings = crate::settings::Settings::load();
                    self.progress = crate::settings::Progress::load();
                    self.marks = crate::settings::Bookmarks::load();
                    self.notes = crate::settings::Highlights::load();
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let _ = tx.send(crate::library::Library::scan());
                    });
                    self.lib_rx = Some(rx);
                    self.covers.clear();
                    self.canvas_key = None;
                    self.panel_page = self.settings.panel_page.min(2) as usize;
                    self.apply_read_style();
                    self.redraw();
                    self.toast = Some((
                        format!("已从备份还原：{}", dir.to_string_lossy()),
                        ctx.input(|i| i.time),
                    ));
                }
                Err(e) => self.error = Some(e),
            }
        }

        if let Some(idx) = theme_pick {
            if idx != self.settings.theme {
                self.settings.theme = idx;
                // 选日间主题就退出夜间模式：两套主题互不覆盖。
                self.settings.night_mode = false;
                changed = true;
            }
        }
        if let Some(idx) = night_pick {
            if idx != self.settings.night {
                self.settings.night = idx;
                self.settings.night_mode = true;
                changed = true;
            }
        }
        if let Some(on) = night_mode_pick {
            if on != self.settings.night_mode {
                self.settings.night_mode = on;
                changed = true;
            }
        }

        if font_changed {
            let px = self.settings.size * (96.0 / 72.0);
            let fam = if self.settings.font.is_empty() {
                None
            } else {
                Some(self.settings.font.as_str())
            };
            let fonts = crate::render::glyph::load(self.font_db.clone(), px, fam, fam);
            if let (Some(f), Some(r)) = (fonts, self.renderer.as_mut()) {
                r.set_fonts(f);
            }
            self.prefetcher = self.renderer.as_ref().map(|r| {
                crate::render::prefetch::PagePrefetcher::new(r.fonts.clone(), r.store.clone())
            });
            self.prefetch_slots.clear();
            self.prefetch_view = None;
            // 界面文字同样换成设置里选的字体，保证 UI 与正文观感一致。
            let pref = if self.settings.font.is_empty() {
                None
            } else {
                Some(self.settings.font.clone())
            };
            install_fonts(ctx, &self.font_db, pref.as_deref());
        }

        if changed {
            self.settings.save();
            self.apply_read_style();
            self.canvas_key = None;
        }
    }

    /// 「自定义排版」弹窗：行距 / 段距 / 缩进 / 边距这些细项全关在这里。
    /// 面板第二页只留一个入口按钮，翻页起手不会再蹭到滑条；细项松手后
    /// 才按 `TYPO_SETTLE` 统一生效（见 `mark_read_style`），拖动照样跟手。
    fn typo_custom_popup(&mut self, ctx: &egui::Context) {
        if !self.show_typo_custom {
            return;
        }
        let mut open = true;
        let mut done = false;
        let mut changed = false;
        let mut named = false;
        let mut save: Option<usize> = None;
        let mut apply: Option<usize> = None;
        let mut clear: Option<usize> = None;
        let mut reset = false;
        let popup_w = (ctx.content_rect().size().x - 48.0).clamp(232.0, 380.0);
        egui::Window::new("自定义排版")
            .order(egui::Order::Foreground)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .constrain_to(ctx.content_rect())
            .show(ctx, |ui| {
                ui.set_min_width(popup_w);
                ui.set_max_width(popup_w);
                changed |= typo_slider_row(
                    ui,
                    "行距",
                    &mut self.settings.spacing,
                    SPACING_MIN..=SPACING_MAX,
                    0.05,
                    spacing_label,
                );
                changed |= typo_slider_row(
                    ui,
                    "段距",
                    &mut self.settings.para_gap,
                    PARA_GAP_MIN..=PARA_GAP_MAX,
                    0.1,
                    |v| format!("{v:.1}"),
                );
                changed |= typo_slider_row(
                    ui,
                    "首行缩进",
                    &mut self.settings.indent,
                    INDENT_MIN..=INDENT_MAX,
                    1.0,
                    |v| format!("{} 字", v.round() as i32),
                );
                changed |= typo_slider_row(
                    ui,
                    "上下边距",
                    &mut self.settings.pad_y,
                    PAD_Y_MIN..=PAD_Y_MAX,
                    PAD_STEP as f64,
                    |v| format!("{} px", v.round() as i32),
                );
                changed |= typo_slider_row(
                    ui,
                    "左右边距",
                    &mut self.settings.pad_x,
                    PAD_X_MIN..=PAD_X_MAX,
                    PAD_STEP as f64,
                    |v| format!("{} px", v.round() as i32),
                );
                ui.separator();
                ui.label(
                    RichText::new("保存方案（最多 3 套，保存后可在面板第二页底部直接套用）")
                        .size(13.0)
                        .weak(),
                );
                for i in 0..TYPO_SLOTS {
                    let used = self
                        .settings
                        .typo_slots
                        .get(i)
                        .map(|s| s.used)
                        .unwrap_or(false);
                    let mut name = self
                        .settings
                        .typo_slots
                        .get(i)
                        .map(|s| s.name.clone())
                        .unwrap_or_default();
                    ui.horizontal(|ui| {
                        if ui
                            .add_sized(
                                [140.0, 30.0],
                                egui::TextEdit::singleline(&mut name)
                                    .hint_text(format!("方案{}", i + 1)),
                            )
                            .changed()
                        {
                            if let Some(s) = self.settings.typo_slots.get_mut(i) {
                                s.name = name;
                            }
                            named = true;
                        }
                        if ui
                            .add_sized(
                                [78.0, 30.0],
                                egui::Button::new(RichText::new("存为").size(13.5)),
                            )
                            .clicked()
                        {
                            save = Some(i);
                        }
                        if ui
                            .add_enabled(
                                used,
                                egui::Button::new(RichText::new("套用").size(13.5))
                                    .min_size(vec2(78.0, 30.0)),
                            )
                            .clicked()
                        {
                            apply = Some(i);
                        }
                        if ui
                            .add_enabled(
                                used,
                                egui::Button::new(RichText::new("删除").size(13.5))
                                    .min_size(vec2(78.0, 30.0)),
                            )
                            .clicked()
                        {
                            clear = Some(i);
                        }
                    });
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if ui
                        .add_sized(
                            [130.0, 30.0],
                            egui::Button::new(RichText::new("恢复标准排版").size(13.5)),
                        )
                        .clicked()
                    {
                        reset = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add_sized(
                                [80.0, 30.0],
                                egui::Button::new(RichText::new("完成").size(13.5)),
                            )
                            .clicked()
                        {
                            done = true;
                        }
                    });
                });
            });
        self.show_typo_custom = open && !done;
        // 滑条改动才算「自定义」；存方案 / 删方案只是改槽位，不该把当前
        // 排版从预设挪到自定义去，否则面板上的高亮会莫名其妙跳走。
        let mut dirty = false;
        if changed {
            self.settings.mark_typo_custom();
            dirty = true;
        }
        if let Some(i) = save {
            if self.settings.save_typo_slot(i) {
                dirty = true;
            }
        }
        if let Some(i) = apply {
            if self.settings.apply_typo_slot(i) {
                dirty = true;
            }
        }
        if let Some(i) = clear {
            self.settings.clear_typo_slot(i);
            dirty = true;
        }
        if reset {
            self.settings.apply_preset(1);
            dirty = true;
        }
        if dirty || named {
            self.settings.save();
        }
        if dirty {
            self.apply_read_style();
        }
    }

    fn context_menu(&mut self, ctx: &egui::Context) {
        let pos = match self.menu {
            Some(p) => p,
            None => return,
        };
        let sel = self
            .reader
            .as_ref()
            .map(|r| r.selection_text().trim().to_string())
            .unwrap_or_default();
        let has_sel = !sel.is_empty();
        let mut close = false;
        let mut copy = false;
        let mut lookup = false;
        let mut mark = false;
        let mut line = false;
        let sel_range = self.reader.as_ref().and_then(|r| r.sel);
        let has_line = match (sel_range, self.reader.as_ref()) {
            (Some((a, b)), Some(r)) => self
                .notes
                .list(&self.cur_key)
                .iter()
                .any(|h| h.chapter == r.chapter && h.start == a && h.end == b),
            _ => false,
        };

        let resp = egui::Area::new(egui::Id::unique("ctx_menu"))
            .order(egui::Order::Tooltip)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(112.0);
                    ui.add_enabled_ui(has_sel, |ui| {
                        if ui.button("复制").clicked() {
                            copy = true;
                            close = true;
                        }
                    });
                    ui.add_enabled_ui(has_sel, |ui| {
                        if ui.button("查词").clicked() {
                            lookup = true;
                            close = true;
                        }
                    });
                    ui.add_enabled_ui(has_sel, |ui| {
                        if ui
                            .button(if has_line { "取消划线" } else { "划线" })
                            .clicked()
                        {
                            line = true;
                            close = true;
                        }
                    });
                    if ui.button("书签").clicked() {
                        mark = true;
                        close = true;
                    }
                });
            });

        if copy {
            ctx.copy_text(sel.clone());
            // 复制完立即收起菜单，并浮出一条自动消失的「已复制」提示。
            self.menu = None;
            let t = ctx.input(|i| i.time);
            self.toast = Some(("已复制".to_string(), t));
        }
        if lookup {
            let url = format!(
                "https://www.bing.com/dict/search?q={}",
                urlencode(&sel)
            );
            if !open_url(&url) {
                ctx.copy_text(sel.clone());
                self.error = Some(format!("已复制「{sel}」，可粘贴到词典查询"));
            }
        }
        if mark {
            if let Some(r) = &self.reader {
                let off = match r.sel {
                    Some((a, _)) => a,
                    _ => r.top_offset(),
                };
                let key = self.cur_key.clone();
                let label = mark_label(r, off);
                self.marks.add(&key, r.chapter, off, label);
                self.error = Some("已添加书签".to_string());
            }
        }
        if line {
            if let (Some((a, b)), Some(ch)) = (sel_range, self.reader.as_ref().map(|r| r.chapter))
            {
                let key = self.cur_key.clone();
                if has_line {
                    self.notes.remove(&key, ch, a, b);
                } else {
                    // 与 iReader 一致：划线时先弹窗选颜色/样式，默认沿用上次的选择。
                    self.open_note(a, b, String::new(), Some(pos));
                }
                self.canvas_key = None;
            }
        }
        if close || (ctx.input(|i| i.pointer.any_pressed()) && !resp.response.contains_pointer())
        {
            self.menu = None;
        }
    }

    /// 打开划线笔记浮窗：已有划线沿用其颜色/样式，新划线用上次选过的默认值。
    fn open_note(&mut self, a: usize, b: usize, text: String, pos: Option<egui::Pos2>) {
        let ch = self.reader.as_ref().map(|r| r.chapter).unwrap_or(0);
        let old = self
            .notes
            .list(&self.cur_key)
            .iter()
            .find(|h| h.chapter == ch && h.start == a && h.end == b)
            .map(|h| (h.color, h.style));
        let (color, style) = old.unwrap_or((self.settings.hl_color, self.settings.hl_style));
        // 点中已有划线时记下它的区间：微调区间时这条划线跟着走（附注也一起走），
        // 新划线（没点中任何划线）则留空。
        let seed = old.map(|_| (a, b));
        self.note_edit = Some(NoteEdit {
            a,
            b,
            text,
            color,
            style,
            seed,
            carried: old.is_some(),
        });
        self.note_pos = pos;
        self.note_peek = None;
    }

    /// 划线笔记的只读浮窗：点划线尾端标记时弹出，只显示笔记内容，不提供编辑。
    /// 想看 / 改笔记要点划线本身（那时才弹编辑浮窗）。
    ///
    /// 样式做成一张便签：暖黄底 + 深橄榄字，一眼就和正文区分开。
    fn note_peek_popup(&mut self, ctx: &egui::Context) {
        let (a, b, note, at) = match &self.note_peek {
            Some(v) => (v.0, v.1, v.2.clone(), v.3),
            None => return,
        };
        const FONT: f32 = 14.0;
        // 便签配色：#FFF7C2 底 + #6B6444 字。用户给的 #8F8B6D 在这个底上
        // 对比度只有 3.2:1，14px 的小字读起来发虚；压深一档到 #6B6444 约 5.5:1，
        // 还是同一套橄榄棕，看着仍是浅色便签，读起来不费眼。
        const BG: Color32 = Color32::from_rgb(0xFF, 0xF7, 0xC2);
        const INK: Color32 = Color32::from_rgb(0x6B, 0x64, 0x44);
        const EDGE: Color32 = Color32::from_rgb(0xE8, 0xDC, 0x93);
        let pad_x = self
            .reader
            .as_ref()
            .map(|r| r.pad_x_px())
            .unwrap_or(reader::PAD_X);
        // 便签只装笔记正文；笔记是空白时退回显示划线原文，免得弹出个空框。
        let body = if note.trim().is_empty() {
            let quote = match &self.reader {
                Some(r) => crate::reader::selection::selection_text(&r.view, (a, b)),
                None => String::new(),
            };
            quote.split_whitespace().collect::<Vec<_>>().join(" ")
        } else {
            note.trim().to_string()
        };
        // 估算单行内容宽度（CJK 按全角，西文按半角），只用来定浮层宽度。
        let ink: f32 = body
            .lines()
            .map(|l| {
                l.chars()
                    .map(|c| if crate::text::is_wide(c) { FONT } else { FONT * 0.55 })
                    .sum::<f32>()
            })
            .fold(0.0_f32, f32::max);
        let max_w = self
            .canvas_rect
            .map(|r| (r.width() - 2.0 * pad_x).clamp(160.0, 420.0))
            .unwrap_or(320.0);
        // 左右内边距各 10，再留一点余量给换行处的半个字宽。
        let want = (ink + 26.0).clamp(96.0, max_w);
        let inner_w = (want - 20.0).max(40.0);
        // 高度按内容估：换行后的行数 × 行高 + 内边距。用固定高度去夹页底的话，
        // 短笔记会被顶到「页底往上老远」，同一段里连点两枚标记就像浮窗没挪窝。
        let rows: f32 = body
            .lines()
            .map(|l| {
                let w: f32 = l
                    .chars()
                    .map(|c| if crate::text::is_wide(c) { FONT } else { FONT * 0.55 })
                    .sum();
                (w / inner_w).ceil().max(1.0)
            })
            .sum::<f32>()
            .max(1.0);
        let est_h = rows * FONT * 1.45 + 18.0;
        let mut pos = at;
        if let Some(base) = self.canvas_rect {
            pos.x = pos
                .x
                .clamp(base.left() + 8.0, (base.right() - want - 12.0).max(base.left() + 8.0));
            pos.y = (pos.y + 18.0).clamp(
                base.top() + 8.0,
                (base.bottom() - est_h - 8.0).max(base.top() + 8.0),
            );
        }
        let resp = egui::Area::new(egui::Id::unique("note_peek"))
            .order(egui::Order::Tooltip)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(BG)
                    .corner_radius(6)
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .stroke(egui::Stroke::new(1.0, EDGE))
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 3],
                        blur: 8,
                        spread: 0,
                        color: Color32::from_black_alpha(40),
                    })
                    .show(ui, |ui| {
                        // 内容宽 = 浮层宽减左右内边距（各 10），`want` 与实际尺寸才对得上。
                        ui.set_max_width((want - 20.0).max(40.0));
                        ui.add(
                            egui::Label::new(RichText::new(body).size(FONT).color(INK)).wrap(),
                        );
                    });
            });
        // 记下浮窗矩形：按在浮窗上不该被当成「点空白处关浮窗」，也不该抓手柄。
        self.note_rect = Some(resp.response.rect);
    }

    /// 弹注浮窗：显示 aside 注释正文，点「×」或点正文任意处关闭。
    /// 宽度按注释内容自适应：短注释收窄，长注释在阅读区内换行。
    fn aside_popup(&mut self, ctx: &egui::Context) {
        let (text, at) = match &self.aside_pop {
            Some(v) => (v.0.clone(), v.1),
            None => return,
        };
        const FONT: f32 = 14.0;
        let pad_x = self
            .reader
            .as_ref()
            .map(|r| r.pad_x_px())
            .unwrap_or(reader::PAD_X);
        // 估算单行内容宽度（CJK 按全角，西文按半角），只用来定浮层宽度。
        let ink: f32 = text
            .chars()
            .map(|c| if crate::text::is_wide(c) { FONT } else { FONT * 0.55 })
            .sum();
        let max_w = self
            .canvas_rect
            .map(|b| (b.width() - 2.0 * pad_x).clamp(160.0, 420.0))
            .unwrap_or(320.0);
        // 标题行 + 内边距 + 少量富余，保证短注释不换行、长注释按上限换行。
        let want = (ink + 48.0).clamp(120.0, max_w);
        let mut pos = at;
        if let Some(base) = self.canvas_rect {
            pos.x = pos
                .x
                .clamp(base.left() + 8.0, (base.right() - want - 12.0).max(base.left() + 8.0));
            pos.y = (pos.y + 18.0)
                .clamp(base.top() + 8.0, (base.bottom() - 180.0).max(base.top() + 8.0));
        }
        let mut close = false;
        egui::Area::new(egui::Id::unique("aside_pop"))
            .order(egui::Order::Tooltip)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(want);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("注释").size(12.0).strong());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("×").clicked() {
                                close = true;
                            }
                        });
                    });
                    ui.add(egui::Label::new(RichText::new(text).size(FONT)).wrap());
                });
            });
        if close {
            self.aside_pop = None;
        }
    }

    fn note_window(&mut self, ctx: &egui::Context) {
        // 本帧若没画出浮窗，矩形就作废（下一帧按新的位置重新记）。
        self.note_rect = None;
        // 拖选区手柄期间把浮窗整个藏起来：手指要够到页底的手柄，浮窗贴在那儿
        // 既挡视线又抢指针；松手后按新选区的位置重新浮出（内容不丢，也不提交）。
        if self.sel_handle.is_some() {
            return;
        }
        let (a, b, mut text, mut color, mut style, seed, carried) = match &self.note_edit {
            Some(n) => (n.a, n.b, n.text.clone(), n.color, n.style, n.seed, n.carried),
            None => return,
        };
        let ch = self.reader.as_ref().map(|r| r.chapter).unwrap_or(0);
        let th = self.th();
        // 与已有划线有交集就算「已存在」：浮窗里才显示「删除划线」。
        let exists = self
            .notes
            .list(&self.cur_key)
            .iter()
            .any(|h| h.chapter == ch && h.start < b && a < h.end);
        let mut del = false;
        let mut close = false;
        let mut copy = false;
        let mut clear = false;
        let mut pos = self.note_pos.unwrap_or_else(|| {
            self.canvas_rect
                .map(|r| r.center())
                .unwrap_or_else(|| pos2(200.0, 200.0))
        });
        if let Some(base) = self.canvas_rect {
            // 浮窗尺寸估计：宽 268，高按「标题 + 四行输入 + 颜色/样式 + 按钮」算。
            const POP_W: f32 = 276.0;
            const POP_H: f32 = 214.0;
            // 选区在上半页就贴到选区下方，在下半页就翻到选区上方：
            // 永远浮在「离选区近、又有空地」的那一侧，不盖住选区与手柄。
            let (sel_top, sel_bottom) = match self.sel_screen_rect() {
                Some(s) => (s.top(), s.bottom()),
                None => (pos.y, pos.y),
            };
            let upper = sel_top < base.center().y;
            let mut y = if upper {
                sel_bottom + 18.0
            } else {
                sel_top - 18.0 - POP_H
            };
            // 选的那一侧放不下就翻到另一侧（页底 / 页顶的选区仍然能完整看到浮窗）。
            if y + POP_H > base.bottom() - 8.0 {
                y = sel_top - 18.0 - POP_H;
            }
            if y < base.top() + 8.0 {
                y = sel_bottom + 18.0;
            }
            pos.x = pos.x.clamp(base.left() + 8.0, (base.right() - POP_W).max(base.left() + 8.0));
            pos.y = y.clamp(base.top() + 8.0, (base.bottom() - POP_H).max(base.top() + 8.0));
        }
        let resp = egui::Area::new(egui::Id::unique("note_pop"))
            .order(egui::Order::Tooltip)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(268.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("划线笔记").size(12.0).strong());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("×").clicked() {
                                close = true;
                            }
                        });
                    });
                    let resp = ui.add(
                        egui::TextEdit::multiline(&mut text)
                            .desired_width(268.0)
                            .desired_rows(4)
                            .hint_text("输入附注，可留空"),
                    );
                    if resp.has_focus() {
                        self.note_edit = Some(NoteEdit {
                            a,
                            b,
                            text: text.clone(),
                            color,
                            style,
                            seed,
                            carried,
                        });
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("颜色").size(12.0));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let _ = ui.color_edit_button_srgb(&mut color);
                            for c in HL_PRESETS.iter().rev() {
                                let (r, resp) =
                                    ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
                                let col = Color32::from_rgb(c[0], c[1], c[2]);
                                ui.painter().circle_filled(r.center(), 6.5, col);
                                if resp.hovered() {
                                    ui.painter().circle_stroke(
                                        r.center(),
                                        7.5,
                                        egui::Stroke::new(1.0, col),
                                    );
                                }
                                if resp.clicked() {
                                    color = *c;
                                }
                                if color == *c {
                                    ui.painter().circle_stroke(
                                        r.center(),
                                        8.5,
                                        egui::Stroke::new(1.5, accent(th)),
                                    );
                                }
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("样式").size(12.0));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            for (i, name) in ["点线", "波浪", "直线"].iter().enumerate() {
                                let idx = 2 - i as u8;
                                let on = style == idx;
                                if ui
                                    .selectable_label(on, RichText::new(*name).size(12.0))
                                    .clicked()
                                    && !on
                                {
                                    style = idx;
                                }
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        if ui.button("复制").clicked() {
                            copy = true;
                        }
                        if exists && ui.button("删除划线").clicked() {
                            del = true;
                        }
                        // 清空笔记：把输入框内容抹掉，收起浮窗时按空串写回，
                        // 这条划线就不再挂笔记（标识随之消失，划线本身保留）。
                        if !text.trim().is_empty() && ui.button("清空笔记").clicked() {
                            clear = true;
                        }
                    });
                });
            });
        let key = self.cur_key.clone();
        // 记下浮窗实际占的矩形：手柄命中范围是 26 点，会和浮窗边缘重叠，
        // 按在浮窗上时不能再当成「抓手柄」。
        self.note_rect = Some(resp.response.rect);
        if clear {
            // 直接清掉本帧的编辑文本：输入框每帧都从 `text` 重建，
            // 末尾把 `text` 写回 `note_edit`，下一帧就是空的；
            // 提交时按空串落盘（见 `Highlights::insert`），这条划线就不再挂笔记。
            text.clear();
        }
        if copy {
            if let Some(r) = &self.reader {
                let txt = crate::reader::selection::selection_text(&r.view, (a, b));
                ctx.copy_text(txt);
            }
            // 复制后收起浮窗（不新建划线、也不改已有划线），并浮出「已复制」提示。
            self.note_edit = None;
            self.note_pos = None;
            self.canvas_key = None;
            if let Some(r) = &mut self.reader {
                r.sel = None;
                r.anchor = None;
                r.press = None;
            }
            let t = ctx.input(|i| i.time);
            self.toast = Some(("已复制".to_string(), t));
            return;
        }
        if del {
            // 删除划线：选区覆盖到的整段一起删（一段里可能挂着好几条），
            // 只删一条会留下「回退成一个」的残条。选区没压住任何划线时
            // 退回浮窗开出来时那条（手柄拖走了区间也认它）。
            let hits: Vec<(usize, usize)> = self
                .notes
                .list(&key)
                .iter()
                .filter(|h| h.chapter == ch && h.start < b && a < h.end)
                .map(|h| (h.start, h.end))
                .collect();
            match hits.first() {
                Some(_) => {
                    for (sa, sb) in hits {
                        self.notes.remove(&key, ch, sa, sb);
                    }
                }
                None => {
                    if let Some((sa, sb)) = seed {
                        self.notes.remove(&key, ch, sa, sb);
                    }
                }
            }
            self.note_edit = None;
            self.note_pos = None;
            self.canvas_key = None;
            if let Some(r) = &mut self.reader {
                r.sel = None;
                r.anchor = None;
                r.press = None;
            }
            return;
        }
        if close {
            // 点 × 是「取消」：不写任何东西，回到浮窗打开时的状态。
            // 已有划线（含无笔记的）原样留着——想删它得点「删除划线」；
            // 长按新划的线本来就没落盘，取消即作废。
            self.note_edit = None;
            self.note_pos = None;
            self.canvas_key = None;
            if let Some(r) = &mut self.reader {
                r.sel = None;
                r.anchor = None;
                r.press = None;
            }
            return;
        }
        if ctx.input(|i| i.pointer.any_pressed())
            && !resp.response.contains_pointer()
            // 按在选区手柄 / 选中的文字上是为了微调区间，不该顺手关掉浮窗。
            && !self.press_on_handle(ctx)
            && !self.press_on_selection(ctx)
            && !egui::Popup::is_any_open(ctx)
        {
            // 点浮窗以外的地方即自动保存（没有「保存」按钮）：先把本帧的编辑内容写回，再提交。
            self.note_edit = Some(NoteEdit {
                a,
                b,
                text,
                color,
                style,
                seed,
                carried,
            });
            self.commit_note();
            // 这一下按压只是用来关浮窗：本帧的点击 / 拖动一律吞掉，不翻页。
            self.note_closed = true;
            return;
        }
        self.note_edit = Some(NoteEdit {
            a,
            b,
            text,
            color,
            style,
            seed,
            carried,
        });
    }

    /// 提交当前划线笔记浮窗（浮窗关闭时自动调用），随后收起选区。
    fn commit_note(&mut self) {
        let Some(n) = self.note_edit.take() else {
            self.note_pos = None;
            return;
        };
        self.note_pos = None;
        self.canvas_key = None;
        let ch = match &self.reader {
            Some(r) => r.chapter,
            None => return,
        };
        if n.b > n.a {
            let key = self.cur_key.clone();
            // 点划线开出来的编辑：区间被微调过仍算同一条划线，附注跟着一起挪。
            // 长按开出来的新划线不算——那只是借用它当前的颜色/样式，旧区间原样留着。
            if n.carried {
                if let Some((sa, sb)) = n.seed {
                    if (sa, sb) != (n.a, n.b) {
                        // 区间变了就是把这条划线挪到新位置：旧区间撤掉再按新区间写回，
                        // 否则新旧两段并存会变成两条一样的划线。
                        self.notes.remove(&key, ch, sa, sb);
                    }
                }
            }
            // 选区可以压住已有划线（选区还用来复制），落盘前退到没被占的部分：
            // 与预览同一套几何（`preview_span`），用户看到的回退范围就是最终存下的范围。
            if let Some((a, b)) = self.preview_span(ch, &n) {
                if self.notes.add(&key, ch, a, b, n.text.clone(), n.color, n.style) {
                    // 记住本次选的颜色 / 样式，下次新建划线时默认沿用。
                    self.settings.hl_color = n.color;
                    self.settings.hl_style = n.style;
                    self.settings.save();
                }
            }
        }
        if let Some(r) = &mut self.reader {
            r.sel = None;
            r.anchor = None;
            r.press = None;
        }
    }

    /// 这条待保存划线最终会落在哪一段：从选区里挖掉已有划线占的段，取剩下最长的
    /// 一段（并列取靠前的）。划线之间不允许重叠（重叠后删一条会连带删掉另一条），
    /// 但选区本身可以重叠（选区还用来复制），所以在这里把压住的部分退掉，
    /// 行首、行尾各留一截碎片的情况不会出现（只留最长的一段）。
    /// 整段都被已有划线占满时返回 None——没有可退的位置，这条划线不落盘。
    ///
    /// 点已有划线编辑（`carried`）时，它自己那条不算「被占」：区间没变就是同一条，
    /// 区间变了则是这条划线要挪过去，提交时旧区间会先撤掉。
    fn preview_span(&self, ch: usize, n: &NoteEdit) -> Option<(usize, usize)> {
        let taken: Vec<(usize, usize)> = self
            .notes
            .list(&self.cur_key)
            .iter()
            .filter(|h| h.chapter == ch)
            .filter(|h| !(n.carried && n.seed == Some((h.start, h.end))))
            .map(|h| (h.start, h.end))
            .collect();
        longest_free_span(&taken, n.a, n.b)
    }

    /// 拖选区时同步浮窗里待保存的区间（提交时按这里的区间写回）。
    /// 浮窗里的附注始终是用户自己写的，不随区间变化清空：长按新划线从空白开始，
    /// 点已有划线编辑时附注本来就属于那条线、跟着一起挪。
    fn sync_note_range(edit: &mut Option<NoteEdit>, a: usize, b: usize) {
        let Some(n) = edit.as_mut() else {
            return;
        };
        if (n.a, n.b) == (a, b) {
            return;
        }
        n.a = a;
        n.b = b;
    }

    /// 本次按下是否落在选区手柄的命中范围内（用于区分「微调选区」与「点空白处」）。
    fn press_on_handle(&self, ctx: &egui::Context) -> bool {
        let (Some(p), Some((hs, he))) = (
            ctx.input(|i| i.pointer.press_origin()),
            self.sel_handle_positions(),
        ) else {
            return false;
        };
        (p - hs).length().min((p - he).length()) <= HANDLE_HIT
    }

    /// 本次按下是否落在当前选区上：按在选中的文字上是要拖选块（延长 / 缩短选区），
    /// 不能顺手把笔记浮窗关掉。
    fn press_on_selection(&self, ctx: &egui::Context) -> bool {
        let (Some(p), Some(base), Some(r)) = (
            ctx.input(|i| i.pointer.press_origin()),
            self.canvas_rect,
            self.reader.as_ref(),
        ) else {
            return false;
        };
        let Some((a, b)) = r.sel else {
            return false;
        };
        let z = self.ui_zoom();
        let x = (p.x - base.left()) / z;
        let y = (p.y - base.top()) / z + r.scroll;
        r.layout
            .rects_for_range(a, b)
            .iter()
            .any(|&(rx, ry, rw, rh)| {
                x >= rx - 4.0 && x <= rx + rw + 4.0 && y >= ry - 8.0 && y <= ry + rh + 8.0
            })
    }

    fn error_toast(&mut self, ctx: &egui::Context) {
        let msg = match &self.error {
            Some(m) => m.clone(),
            None => return,
        };
        egui::Window::new("提示")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label(msg);
                if ui.button("知道了").clicked() {
                    self.error = None;
                }
            });
    }
}

#[cfg(windows)]
#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: *mut std::ffi::c_void,
        op: *const u16,
        file: *const u16,
        params: *const u16,
        dir: *const u16,
        show: i32,
    ) -> *mut std::ffi::c_void;
}

fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn open_url(url: &str) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = std::ffi::OsStr::new(url)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let op: Vec<u16> = std::ffi::OsStr::new("open")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let r = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                wide.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
            )
        };
        return r as usize > 32;
    }
    #[cfg(not(windows))]
    {
        let _ = url;
        false
    }
}

#[cfg(windows)]
#[repr(C)]
struct SysTime {
    year: u16,
    month: u16,
    dow: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    ms: u16,
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetLocalTime(t: *mut SysTime);
}

fn clock_text() -> String {
    #[cfg(windows)]
    {
        let mut t = SysTime {
            year: 0,
            month: 0,
            dow: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            ms: 0,
        };
        unsafe {
            GetLocalTime(&mut t);
        }
        format!("{:02}:{:02}", t.hour, t.minute)
    }
    #[cfg(target_os = "android")]
    {
        crate::platform::status::clock_text()
    }
    #[cfg(not(any(windows, target_os = "android")))]
    {
        String::new()
    }
}

#[cfg(windows)]
#[repr(C)]
struct PowerStatus {
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
    system_status_flag: u8,
    battery_life_time: u32,
    battery_full_life_time: u32,
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetSystemPowerStatus(status: *mut PowerStatus) -> i32;
}

fn battery_text() -> Option<String> {
    #[cfg(windows)]
    {
        let mut s = PowerStatus {
            ac_line_status: 255,
            battery_flag: 255,
            battery_life_percent: 255,
            system_status_flag: 0,
            battery_life_time: u32::MAX,
            battery_full_life_time: u32::MAX,
        };
        unsafe {
            GetSystemPowerStatus(&mut s);
        }
        if s.battery_life_percent != 255 && s.battery_flag & 128 == 0 {
            return Some(format!("{}%", s.battery_life_percent));
        }
        None
    }
    #[cfg(target_os = "android")]
    {
        crate::platform::status::battery_text()
    }
    #[cfg(not(any(windows, target_os = "android")))]
    {
        None
    }
}

#[derive(Clone, Copy)]
struct BarCols {
    fg: Color32,
    dim: Color32,
    faint: Color32,
    hover: Color32,
    accent: Color32,
    /// 选中态用的蓝色：主题色卡、分页标签高亮统一走这一色，
    /// 不跟面板的暖橙强调色混用（橙框画在羊皮纸 / 护眼底色上分不清）。
    sel: Color32,
}

/// 正方圆角的取色块。egui 自带的取色按钮是 40×18 的长方块，塞在设置行里很难看，
/// 这里自己画一个 30×30 的圆角色块，点开还是原来的取色面板。
fn color_swatch(ui: &mut egui::Ui, rgb: &mut [u8; 3], salt: &str) -> bool {
    let side = 30.0f32;
    let (rect, resp) = ui.allocate_exact_size(vec2(side, side), Sense::click());
    let popup_id = ui.make_persistent_id(salt);
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let v = ui.visuals();
    let stroke = if open {
        v.widgets.open.fg_stroke
    } else if resp.hovered() {
        v.widgets.hovered.fg_stroke
    } else {
        v.widgets.inactive.fg_stroke
    };
    ui.painter()
        .rect_filled(rect, 7.0, Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
    ui.painter()
        .rect_stroke(rect, 7.0, stroke, egui::StrokeKind::Inside);
    let mut srgba = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
    let mut changed = false;
    egui::Popup::menu(&resp)
        .id(popup_id)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.spacing_mut().slider_width = 220.0;
            if egui::color_picker::color_picker_color32(
                ui,
                &mut srgba,
                egui::color_picker::Alpha::Opaque,
            ) {
                changed = true;
            }
        });
    if changed {
        rgb[0] = srgba.r();
        rgb[1] = srgba.g();
        rgb[2] = srgba.b();
    }
    resp.on_hover_text("点击选择颜色");
    changed
}

/// 行距显示：预设里有 1.25 / 1.4 / 1.8 这种「.05 进位」的档位，
/// 只保留一位小数会把 1.25 显示成 1.2，看起来和实际排版对不上。
fn spacing_label(v: f32) -> String {
    if (v * 100.0).round() % 10.0 == 0.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.2}")
    }
}

/// 「自定义排版」弹窗里的一行滑条：左侧标签、右侧实时数值，拖完松手才生效。
fn typo_slider_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    step: f64,
    fmt: fn(f32) -> String,
) -> bool {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(14.0));
        let mut changed = false;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            // 数值槽宽度固定：数字位数变化（1.4 → 1.45、96 px → 8 px）时滑条
            // 不会跟着左右跳。原生 Slider 自带的数值框关掉，只留这一处读数——
            // 两处数字挨在一起、拖动时还各刷各的，看起来就是重影糊成一片。
            let shown = fmt(*value);
            ui.allocate_ui_with_layout(
                vec2(64.0, 22.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(shown).size(13.0).weak())
                            .wrap_mode(egui::TextWrapMode::Extend),
                    );
                },
            );
            changed = ui
                .add_sized(
                    [200.0, 22.0],
                    egui::Slider::new(value, range)
                        .step_by(step)
                        .show_value(false),
                )
                .changed();
        });
        changed
    })
    .inner
}

/// 底部分页标签的小图标：手画矢量，和顶栏返回箭头同一套画法。
/// 0 亮度=太阳；1 排版=字母 A；2 翻页=左右两个箭头。
fn panel_tab_icon(p: &egui::Painter, i: usize, c: egui::Pos2, col: Color32) {
    let st = egui::Stroke::new(1.7, col);
    match i {
        0 => {
            p.circle_stroke(c, 5.0, st);
            for k in 0..8 {
                let a = std::f32::consts::FRAC_PI_4 * k as f32;
                let (s, co) = a.sin_cos();
                p.line_segment(
                    [
                        pos2(c.x + co * 7.4, c.y + s * 7.4),
                        pos2(c.x + co * 9.6, c.y + s * 9.6),
                    ],
                    st,
                );
            }
        }
        1 => {
            // 大写 A：两条斜线加一条中横，和正文字体无关，字库换了也不会变样。
            p.line_segment([pos2(c.x - 5.6, c.y + 6.8), pos2(c.x, c.y - 7.2)], st);
            p.line_segment([pos2(c.x, c.y - 7.2), pos2(c.x + 5.6, c.y + 6.8)], st);
            p.line_segment([pos2(c.x - 2.9, c.y + 1.6), pos2(c.x + 2.9, c.y + 1.6)], st);
        }
        _ => {
            // 左右箭头：一页翻过去。
            p.line_segment([pos2(c.x - 8.0, c.y), pos2(c.x - 1.2, c.y)], st);
            p.line_segment([pos2(c.x - 1.2, c.y), pos2(c.x - 4.4, c.y - 3.8)], st);
            p.line_segment([pos2(c.x - 1.2, c.y), pos2(c.x - 4.4, c.y + 3.8)], st);
            p.line_segment([pos2(c.x + 1.2, c.y), pos2(c.x + 8.0, c.y)], st);
            p.line_segment([pos2(c.x + 8.0, c.y), pos2(c.x + 4.4, c.y - 3.8)], st);
            p.line_segment([pos2(c.x + 8.0, c.y), pos2(c.x + 4.4, c.y + 3.8)], st);
        }
    }
}

/// 设置面板里的一行「标签 + 滑条 + 数值」，拖动/点击返回新值。
fn bar_slider(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    row: Rect,
    label: &str,
    value: f32,
    min: f32,
    max: f32,
    text: &str,
    c: BarCols,
    id: egui::Id,
    live: bool,
) -> Option<f32> {
    let ly = row.center().y;
    let label_rect = p.text(
        pos2(row.left(), ly),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(14.0),
        c.fg,
    );
    let value_rect = p.text(
        pos2(row.right(), ly),
        egui::Align2::RIGHT_CENTER,
        text,
        egui::FontId::proportional(13.0),
        c.dim,
    );
    // 轨道两端按标签 / 数值的实际宽度让位：「首行缩进」「上下边距」这类四个字
    // 比固定 46px 的偏移更宽，写死偏移会让轨道和滑块压到字上。
    let track = Rect::from_min_max(
        pos2((label_rect.right() + 12.0).min(row.right()), ly - 2.0),
        pos2((value_rect.left() - 12.0).max(row.left()), ly + 2.0),
    );
    let k = ((value - min) / (max - min)).clamp(0.0, 1.0);
    p.rect_filled(track, 2.0, c.faint);
    let hx = track.left() + track.width() * k;
    p.rect_filled(Rect::from_min_max(track.min, pos2(hx, track.max.y)), 2.0, c.accent);
    p.circle_filled(pos2(hx, ly), 6.0, c.fg);
    let hit = Rect::from_min_max(
        pos2(track.left() - 10.0, ly - 16.0),
        pos2(track.right() + 10.0, ly + 16.0),
    );
    if !live {
        return None;
    }
    let resp = ui.interact(hit, id, Sense::click_and_drag());
    if resp.dragged() || resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let f = ((pos.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
            return Some(min + (max - min) * f);
        }
    }
    None
}

/// 只改透明度：k=0 全透明，k=1 保持原色。
fn fade(c: Color32, k: f32) -> Color32 {
    let k = k.clamp(0.0, 1.0);
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (c.a() as f32 * k) as u8)
}

/// 两色之间插值（含透明度），用于开关这类需要过渡的控件。
fn mix(a: Color32, b: Color32, k: f32) -> Color32 {
    let k = k.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * k) as u8;
    Color32::from_rgba_unmultiplied(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()), f(a.a(), b.a()))
}

fn bar_icon(p: &egui::Painter, kind: usize, c: Pos2, color: Color32) {
    let st = egui::Stroke::new(1.7, color);
    match kind {
        0 => {
            for i in 0..3 {
                let y = c.y - 4.0 + i as f32 * 4.0;
                let w = if i == 2 { 8.0 } else { 7.0 };
                p.line_segment([pos2(c.x - 7.0, y), pos2(c.x - 7.0 + w * 2.0, y)], st);
            }
        }
        1 => {
            p.add(egui::Shape::convex_polygon(
                vec![
                    pos2(c.x - 4.0, c.y - 6.0),
                    pos2(c.x + 4.0, c.y - 6.0),
                    pos2(c.x + 4.0, c.y + 6.0),
                    pos2(c.x, c.y + 2.0),
                    pos2(c.x - 4.0, c.y + 6.0),
                ],
                color,
                egui::Stroke::NONE,
            ));
        }
        2 => {
            p.circle_stroke(pos2(c.x - 1.0, c.y - 1.0), 4.5, st);
            p.line_segment([pos2(c.x + 2.5, c.y + 2.5), pos2(c.x + 6.5, c.y + 6.5)], st);
        }
        3 => {
            p.line_segment([pos2(c.x, c.y - 6.0), pos2(c.x, c.y + 2.0)], st);
            p.add(egui::Shape::convex_polygon(
                vec![
                    pos2(c.x - 4.5, c.y - 1.5),
                    pos2(c.x + 4.5, c.y - 1.5),
                    pos2(c.x, c.y - 7.0),
                ],
                color,
                egui::Stroke::NONE,
            ));
            p.line_segment([pos2(c.x - 5.5, c.y + 6.0), pos2(c.x + 5.5, c.y + 6.0)], st);
        }
        5 => {
            // 日间：太阳。
            p.circle_stroke(c, 3.4, st);
            for k in 0..8 {
                let ang = std::f32::consts::FRAC_PI_4 * k as f32;
                let (s, co) = ang.sin_cos();
                p.line_segment(
                    [
                        pos2(c.x + co * 4.8, c.y + s * 4.8),
                        pos2(c.x + co * 7.2, c.y + s * 7.2),
                    ],
                    st,
                );
            }
        }
        6 => {
            // 夜间：月牙。
            let mut prev: Option<Pos2> = None;
            for i in 0..=18 {
                let a = 0.7 + (std::f32::consts::TAU - 1.4) * (i as f32 / 18.0);
                let pt = pos2(c.x + 6.0 * a.cos(), c.y + 6.0 * a.sin());
                if let Some(q) = prev {
                    p.line_segment([q, pt], st);
                }
                prev = Some(pt);
            }
        }
        _ => {
            p.circle_stroke(c, 3.2, st);
            for k in 0..4 {
                let ang = std::f32::consts::FRAC_PI_2 * k as f32 + std::f32::consts::FRAC_PI_4;
                let (s, co) = ang.sin_cos();
                p.line_segment(
                    [
                        pos2(c.x + co * 4.6, c.y + s * 4.6),
                        pos2(c.x + co * 7.0, c.y + s * 7.0),
                    ],
                    st,
                );
            }
        }
    }
}
fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// 按宽度折行，最多 max_rows 行，放不下的尾部用省略号裁掉（书架标题用）。
fn wrap_lines(
    p: &egui::Painter,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
    max_rows: usize,
) -> std::sync::Arc<egui::text::Galley> {
    let text = text.trim();
    let g = p.layout(text.to_string(), font.clone(), color, width);
    if g.rows.len() <= max_rows {
        return g;
    }
    let mut keep = String::new();
    for row in g.rows.iter().take(max_rows) {
        for gl in row.glyphs.iter() {
            keep.push(gl.chr);
        }
    }
    while !keep.is_empty() {
        let cand = format!("{}…", keep.trim_end());
        let g2 = p.layout(cand, font.clone(), color, width);
        if g2.rows.len() <= max_rows {
            return g2;
        }
        keep.pop();
    }
    p.layout(text.to_string(), font, color, width)
}

/// 把 Unix 秒转成 "YYYY-MM-DD HH:MM"（书架详情里的添加时间）。
fn date_text(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        y,
        m,
        d,
        rem / 3600,
        (rem % 3600) / 60
    )
}


fn toggle_set(set: &mut std::collections::HashSet<std::path::PathBuf>, p: &std::path::Path) {
    if !set.remove(p) {
        set.insert(p.to_path_buf());
    }
}

/// 导入界面左栏：智能导入的候选书，勾选后一次性导入。
///
/// 候选来源在 `importer::scan_smart` 里分流：安卓先查系统媒体索引（一次 ContentResolver
/// 查询，不扫盘），拿不到才退回白名单目录的限量扫描。
///
/// `want_pick` 只置位不弹框：系统文件对话框是阻塞调用，必须在窗口闭包外面跑，
/// 否则会在 egui 的 UI 线程里再进一次事件循环。
fn import_left(
    ui: &mut egui::Ui,
    imp: &mut crate::importer::ImportUi,
    want_pick: &mut bool,
    open_book: &mut Option<std::path::PathBuf>,
) {
    use crate::importer::ImportSort;
    ui.horizontal(|ui| {
        ui.label(RichText::new("智能导入").size(14.0).strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if imp.scanning {
                ui.spinner();
            } else if ui.button("重新扫描").clicked() {
                imp.rescan();
            }
            // 桌面才有可用的原生多选对话框；安卓上这个分支不会执行，按钮也不会画出来。
            if !cfg!(target_os = "android") && ui.button("选择文件").clicked() {
                *want_pick = true;
            }
        });
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new("排序").size(12.0).weak());
        let mut sort = imp.sort;
        egui::ComboBox::from_id_salt("import_sort")
            .selected_text(sort.name())
            .width(96.0)
            .show_ui(ui, |ui| {
                for s in ImportSort::ALL {
                    ui.selectable_value(&mut sort, s, s.name());
                }
            });
        if sort != imp.sort {
            imp.set_sort(sort);
        }
        ui.label(
            RichText::new(format!("{} 本", imp.found.len()))
                .size(12.0)
                .weak(),
        );
    });
    ui.separator();
    let h = (ui.available_height() - 74.0).max(120.0);
    let mut toggles: Vec<std::path::PathBuf> = Vec::new();
    egui::ScrollArea::vertical()
        .id_salt("import_left_list")
        .auto_shrink([false, false])
        .max_height(h)
        .show(ui, |ui| {
            if imp.found.is_empty() && !imp.scanning {
                ui.add_space(6.0);
                ui.label(
                    RichText::new("常见目录里没找到 EPUB：用「目录浏览」翻一翻，或把书放进应用目录")
                        .size(12.0)
                        .weak(),
                );
            }
            for f in &imp.found {
                let mut checked = imp.sel.contains(&f.path);
                ui.horizontal(|ui| {
                    if ui.checkbox(&mut checked, "").changed() {
                        toggles.push(f.path.clone());
                    }
                    ui.vertical(|ui| {
                        // 书名可点：直接在阅读页打开这本书（不勾选也能点，勾选只是为批量导入）。
                        if ui
                            .add(
                                egui::Label::new(RichText::new(f.name()).size(13.0))
                                    .sense(egui::Sense::click()),
                            )
                            .on_hover_text("点击直接打开")
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            *open_book = Some(f.path.clone());
                        }
                        ui.label(
                            RichText::new(format!(
                                "{} · {:.1} MB · {}",
                                f.from_name(),
                                f.size as f64 / 1_048_576.0,
                                date_text(f.mtime)
                            ))
                            .size(11.0)
                            .weak(),
                        );
                    });
                });
            }
        });
    for p in toggles {
        toggle_set(&mut imp.sel, &p);
    }
    ui.separator();
    ui.horizontal(|ui| {
        ui.checkbox(&mut imp.group_files, RichText::new("归入同一分类").size(12.0));
        if imp.group_files {
            ui.add(
                egui::TextEdit::singleline(&mut imp.group)
                    .hint_text("分类名")
                    .desired_width(96.0),
            );
        }
    });
    ui.horizontal(|ui| {
        if ui.button("全选").clicked() {
            for f in &imp.found {
                imp.sel.insert(f.path.clone());
            }
        }
        if ui.button("清空").clicked() {
            imp.sel.clear();
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let n = imp.sel.len();
            let importing = imp.importing;
            let text = if importing {
                format!("导入中 {}/{}", imp.done, imp.total)
            } else {
                format!("导入选中（{n}）")
            };
            if ui
                .add_enabled(
                    n > 0 && !importing,
                    egui::Button::new(RichText::new(text).size(13.0)),
                )
                .clicked()
            {
                let books = imp.selected_books();
                imp.start_import_files(books);
            }
        });
    });
}

/// 导入界面右栏：一层层翻目录，既能勾散书导入，也能把整个文件夹作为分组导入。
fn import_right(
    ui: &mut egui::Ui,
    imp: &mut crate::importer::ImportUi,
    open_book: &mut Option<std::path::PathBuf>,
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("目录浏览").size(14.0).strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("上一级").clicked() {
                if let Some(p) = imp.view.parent.clone() {
                    imp.navigate(p);
                }
            }
        });
    });
    let path_txt = imp.dir.to_string_lossy().to_string();
    ui.label(RichText::new(truncate_chars(&path_txt, 42)).size(11.0).weak())
        .on_hover_text(path_txt);
    if let Some(err) = &imp.view.error {
        ui.label(
            RichText::new(err.clone())
                .size(11.0)
                .color(Color32::from_rgb(0xb0, 0x3a, 0x2a)),
        );
    }
    let h = (ui.available_height() - 92.0).max(100.0);
    let mut nav: Option<std::path::PathBuf> = None;
    let mut toggles: Vec<std::path::PathBuf> = Vec::new();
    egui::ScrollArea::vertical()
        .id_salt("import_right_list")
        .auto_shrink([false, false])
        .max_height(h)
        .show(ui, |ui| {
            for (name, p) in &imp.view.dirs {
                if ui
                    .selectable_label(false, RichText::new(format!("▸ {name}")).size(12.5))
                    .clicked()
                {
                    nav = Some(p.clone());
                }
            }
            if !imp.view.dirs.is_empty() && !imp.view.files.is_empty() {
                ui.separator();
            }
            for f in &imp.view.files {
                let mut checked = imp.dir_sel.contains(&f.path);
                ui.horizontal(|ui| {
                    if ui.checkbox(&mut checked, "").changed() {
                        toggles.push(f.path.clone());
                    }
                    ui.vertical(|ui| {
                        if ui
                            .add(
                                egui::Label::new(RichText::new(f.name()).size(12.5))
                                    .sense(egui::Sense::click()),
                            )
                            .on_hover_text("点击直接打开")
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            *open_book = Some(f.path.clone());
                        }
                        ui.label(
                            RichText::new(format!(
                                "{:.1} MB · {}",
                                f.size as f64 / 1_048_576.0,
                                date_text(f.mtime)
                            ))
                            .size(11.0)
                            .weak(),
                        );
                    });
                });
            }
            if imp.view.dirs.is_empty() && imp.view.files.is_empty() && imp.view.error.is_none() {
                ui.add_space(6.0);
                ui.label(
                    RichText::new("这个目录里没有子目录或 EPUB")
                        .size(12.0)
                        .weak(),
                );
            }
        });
    if let Some(p) = nav {
        imp.navigate(p);
    }
    for p in toggles {
        toggle_set(&mut imp.dir_sel, &p);
    }
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(RichText::new("分组名").size(12.0).weak());
        ui.add(
            egui::TextEdit::singleline(&mut imp.group)
                .hint_text("分类名")
                .desired_width(110.0),
        );
    });
    ui.horizontal(|ui| {
        let importing = imp.importing;
        if ui
            .add_enabled(
                !importing,
                egui::Button::new(RichText::new("导入整个文件夹").size(12.5)),
            )
            .on_hover_text("连同子目录一起导入，作为一个分组")
            .clicked()
        {
            let dir = imp.dir.clone();
            let group = imp.group.clone();
            imp.start_import_dir(dir, group);
        }
        let n = imp.dir_sel.len();
        if ui
            .add_enabled(
                n > 0 && !importing,
                egui::Button::new(RichText::new(format!("导入选中（{n}）")).size(12.5)),
            )
            .clicked()
        {
            let books: Vec<std::path::PathBuf> = imp
                .view
                .files
                .iter()
                .filter(|f| imp.dir_sel.contains(&f.path))
                .map(|f| f.path.clone())
                .collect();
            imp.start_import_files(books);
        }
    });
}

/// 系统文件对话框里多选 EPUB（PC 专用，安卓没有可用的原生对话框）。
#[cfg(not(target_os = "android"))]
fn pick_epubs() -> Option<Vec<std::path::PathBuf>> {
    let v = rfd::FileDialog::new()
        .set_title("选择 EPUB（可多选）")
        .add_filter("EPUB", &["epub"])
        .pick_files()?;
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

fn page_label(cur: Option<usize>, total: Option<usize>) -> String {
    match (cur, total) {
        (Some(c), Some(t)) => format!("{c}/{t}"),
        (c, t) => format!(
            "{}/{}",
            c.map(|v| v.to_string())
                .unwrap_or_else(|| "…".to_string()),
            t.map(|v| v.to_string()).unwrap_or_else(|| "…".to_string())
        ),
    }
}

struct TocRow {
    depth: usize,
    title: String,
    ch: Option<usize>,
    anchor: String,
    key: String,
    has_kids: bool,
    open: bool,
}

fn collect_toc(
    book: &crate::epub::Book,
    nodes: &[TocNode],
    depth: usize,
    cur: usize,
    collapsed: &std::collections::HashSet<String>,
    out: &mut Vec<TocRow>,
) {
    let _ = cur;
    for (i, n) in nodes.iter().enumerate() {
        let idx = book.chapter_by_href(&n.href);
        let anchor = n
            .href
            .split_once('#')
            .map(|(_, a)| a.to_string())
            .unwrap_or_default();
        let title = if n.title.is_empty() {
            "（无标题）".to_string()
        } else {
            n.title.clone()
        };
        let raw = if n.href.is_empty() {
            format!("{}#{}#{}", depth, i, title)
        } else {
            n.href.clone()
        };
        let key = format!("{}::{}", book.id, raw);
        let has_kids = !n.children.is_empty();
        let open = has_kids && !collapsed.contains(&key);
        out.push(TocRow {
            depth,
            title,
            ch: idx,
            anchor,
            key,
            has_kids,
            open,
        });
        if has_kids && open {
            collect_toc(book, &n.children, depth + 1, cur, collapsed, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 页纹理缓存的双维度淘汰：页数超限必淘汰；字节超限也淘汰，
    /// 但只剩一页时（单页本身就超预算，高 DPI 屏很常见）必须留着，
    /// 否则刚画好的那一页会被自己的字节数挤掉，等于每帧白画。
    #[test]
    fn page_cache_evicts_by_count_and_bytes() {
        let over = App::cache_over;
        let (pages, bytes) = (App::cache_pages(), App::cache_bytes());
        assert!(!over(1, bytes), "只有一页时不淘汰");
        assert!(!over(1, bytes * 2), "单页超字节也必须留着");
        assert!(!over(pages, bytes), "页数与字节都没超");
        assert!(over(pages + 1, 0), "超页数必淘汰");
        assert!(over(2, bytes + 1), "超字节且不止一页要淘汰");
    }

    /// 选区压住已有划线时，提交前把多出来的部分退掉：只留最长的一段空闲区间，
    /// 不能拆成行首、行尾各一截碎片；全被占满时没有可退的位置。
    #[test]
    fn free_span_retreats_to_longest_gap() {
        // 没压住任何划线：原样返回。
        assert_eq!(longest_free_span(&[], 10, 20), Some((10, 20)));
        // 首尾相接不算重叠：保持完整区间。
        assert_eq!(
            longest_free_span(&[(0, 10), (20, 30)], 10, 20),
            Some((10, 20))
        );
        // 中间被占：两边剩下一样长，取靠前那段。
        assert_eq!(longest_free_span(&[(13, 17)], 10, 20), Some((10, 13)));
        // 中间被占且两侧不等长：取较长的一侧。
        assert_eq!(longest_free_span(&[(15, 17)], 10, 20), Some((10, 15)));
        assert_eq!(longest_free_span(&[(13, 16)], 10, 20), Some((16, 20)));
        // 起点被占：退到划线末尾之后。
        assert_eq!(longest_free_span(&[(5, 12)], 10, 20), Some((12, 20)));
        // 终点被占：退到划线起点之前。
        assert_eq!(longest_free_span(&[(18, 25)], 10, 20), Some((10, 18)));
        // 整段被占满（含被多条拼起来占满）：没有可退的位置。
        assert_eq!(longest_free_span(&[(8, 22)], 10, 20), None);
        assert_eq!(
            longest_free_span(&[(8, 14), (14, 22)], 10, 20),
            None
        );
        // 多条划线各占一头：只留最长的那段空隙，不会拆成两截。
        assert_eq!(
            longest_free_span(&[(8, 11), (17, 22)], 10, 20),
            Some((11, 17))
        );
    }

}