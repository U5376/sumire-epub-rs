//! 设置与进度持久化（纯文本键值，避免引入 serde）。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const FONT_SIZE_MIN: f32 = 8.0;
pub const FONT_SIZE_MAX: f32 = 24.0;
pub const SPACING_MIN: f32 = 1.0;
pub const SPACING_MAX: f32 = 3.0;
/// 首行缩进（全角字符个数）。
pub const INDENT_MIN: f32 = 0.0;
pub const INDENT_MAX: f32 = 3.0;
/// 段距（段落分隔空行高度的倍数，1.0 为默认）。
pub const PARA_GAP_MIN: f32 = 0.5;
pub const PARA_GAP_MAX: f32 = 2.5;
/// 左右页边距（逻辑像素）。文本到页边的距离是排版属性，不随窗口 / 设备屏幕变化。
/// 下限与上下边距同口径（页眉页脚文字带占位），两个滑条共用同一区间：
/// 边距只有一个含义「墨迹到页边的距离」，左右上下才能调成一样宽。
pub const PAD_X_MIN: f32 = PAGE_BAND;
pub const PAD_X_MAX: f32 = 96.0;
/// 页眉 / 页脚文字带的占位高度（逻辑像素）：章节名 13px 贴在页顶 2px、
/// 页码与时间电量 11px 贴在页底 6px，墨迹各占约 15 / 17px，再留 7px 呼吸间距。
/// 正文上下边距不小于这个值，正文与插图才不会压到页眉页脚。
pub const PAGE_BAND: f32 = 24.0;
/// 上下页边距（逻辑像素）。下限就是页眉页脚文字带的占位高度，再小正文会压字。
pub const PAD_Y_MIN: f32 = PAGE_BAND;
pub const PAD_Y_MAX: f32 = 96.0;
/// 拖动边距滑条时的量化步长（1px），避免连续浮点值与预设的近似判定打架。
pub const PAD_STEP: f32 = 1.0;
pub const ZONE_MIN: f32 = 0.05;
pub const ZONE_MAX: f32 = 0.35;

/// 一套排版预设：行距 / 首行缩进 / 段距 / 左右边距 / 上下边距。
/// 预设只是把这几项参数一次性套上去，落盘仍然是各字段自己的值。
/// 行距 / 缩进 / 段距取自 iReader 的排版资源（`theme_layout_phone35*.xml`：
/// `LineSpace` / `IndentChar` / `SectSpace`）：
/// - 行距 = 1 + `LineSpace`（iReader 的行间距是「在字高之外额外加的比例」）
/// - 段距 = `SectSpace`（段距本身按行高倍数计）
/// 边距不照搬 iReader 的 `Padding` + `Margin`：那套值是按设备屏幕宽度归一化的
/// （phone35 合计 0.18、pad70 0.27、pad100 0.32），照搬到桌面窗口后正文会被
/// 挤成窄条，且窗口越宽越窄。文本到页边的距离是排版属性，用固定逻辑像素，
/// 三档只体现「紧凑 < 标准 < 宽松」的相对关系。
/// 字号不在预设里：iReader 的样式资源只有上面这几项，字号是独立的滑条，
/// 换预设不该顺带把字放大或缩小。
pub struct TypoPreset {
    pub name: &'static str,
    pub spacing: f32,
    pub indent: f32,
    pub para_gap: f32,
    /// 左右页边距（逻辑像素）。
    pub pad_x: f32,
    /// 上下页边距（逻辑像素）。
    pub pad_y: f32,
}

/// 三档默认排版，分别对应 iReader 的「网文 / 默认 / 清爽」三套样式。
/// 上下边距从 `PAGE_BAND`（页眉页脚文字带占位）起算，三档都留出与文字带的呼吸间距；
/// 左右边距取同一个值：三档都让上下左右四边等宽，翻页时正文块在页面上才是正的。
pub const TYPO_PRESETS: [TypoPreset; 3] = [
    // 网文（web）：LineSpace 0.25 / SectSpace 0.5 / IndentChar 0
    TypoPreset {
        name: "紧凑",
        spacing: 1.25,
        indent: 0.0,
        para_gap: 0.5,
        pad_x: PAGE_BAND,
        pad_y: PAGE_BAND,
    },
    // 默认（def）：LineSpace 0.40 / SectSpace 0.5 / IndentChar 2
    TypoPreset {
        name: "标准",
        spacing: 1.4,
        indent: 2.0,
        para_gap: 0.5,
        pad_x: 26.0,
        pad_y: 26.0,
    },
    // 清爽（fresh）：LineSpace 0.80 / SectSpace 1.0 / IndentChar 2
    TypoPreset {
        name: "宽松",
        spacing: 1.8,
        indent: 2.0,
        para_gap: 1.0,
        pad_x: 34.0,
        pad_y: 34.0,
    },
];
pub const UI_SCALE_MIN: f32 = 0.75;
pub const UI_SCALE_MAX: f32 = 1.60;

#[derive(Clone, Debug)]
pub struct Settings {
    pub size: f32,
    pub spacing: f32,
    /// 首行缩进（全角字符个数，0 表示不缩进）。
    pub indent: f32,
    /// 段距：段落之间空行高度的倍数。
    pub para_gap: f32,
    /// 左右页边距（逻辑像素）。
    pub pad_x: f32,
    /// 上下页边距（逻辑像素，页眉页脚文字带画在画布边缘）。
    pub pad_y: f32,
    /// 排版是否处于「自定义」状态：手动改过任意一项排版参数后为真，
    /// 套用三档预设后清零。只看数值判定不行 —— 手动调回预设值的那一档，
    /// 用户意图仍是「自定义」，面板高亮得跟着意图走。
    pub typo_custom: bool,
    /// 自定义排版的记忆值：行距 / 首行缩进 / 段距 / 左右边距 / 上下边距。
    /// 面板点「自定义」时整套恢复，切走再切回来不会丢。
    pub custom_typo: [f32; 5],
    /// 日间主题下标（`theme::DAY` 的顺序，与夜间主题互不影响）；
    /// 取 `theme::DAY.len()` 表示使用自定义配色。
    pub theme: u8,
    /// 夜间主题下标（`theme::NIGHT` 的顺序）。
    pub night: u8,
    /// 是否处于夜间模式：按钮在日间 / 夜间主题之间切换。
    pub night_mode: bool,
    /// 日间「自定义」主题的底色与字色（RGB）。
    pub custom_bg: [u8; 3],
    pub custom_fg: [u8; 3],
    pub font: String,
    pub toc_w: f32,
    pub toc_collapsed: HashSet<String>,
    pub top: bool,
    pub swipe_back: bool,
    /// 左右翻页热区占画布宽度的比例。
    pub zone: f32,
    /// 界面整体缩放（目录、工具栏等小字体放大用）。
    pub ui_scale: f32,
    /// 划线下划线颜色（RGB）。
    pub hl_color: [u8; 3],
    /// 划线样式：0 直线 / 1 波浪 / 2 点线。
    pub hl_style: u8,
    /// 阅读亮度（1.0 为原始亮度，越小画面越暗）。
    pub bright: f32,
    /// 系统亮度按钮：开启时不再叠应用内的调暗层，直接用系统（屏幕）亮度。
    /// 优先级高于亮度滑条：开关开着时滑条的值只做记忆，不参与画面。
    pub sys_bright: bool,
    /// 翻页动画：0 滑动 / 1 仿真 / 2 无动作（即时切换）。
    pub anim: u8,
    /// 窗口位置与大小（逻辑像素 x,y,w,h）。
    pub win: Option<[i32; 4]>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            size: 12.0,
            spacing: 1.4,
            indent: 2.0,
            para_gap: 0.5,
            pad_x: TYPO_PRESETS[1].pad_x,
            pad_y: TYPO_PRESETS[1].pad_y,
            typo_custom: false,
            // 初始自定义值取「标准」档：点自定义先落在一套能看的排版上。
            custom_typo: [
                TYPO_PRESETS[1].spacing,
                TYPO_PRESETS[1].indent,
                TYPO_PRESETS[1].para_gap,
                TYPO_PRESETS[1].pad_x,
                TYPO_PRESETS[1].pad_y,
            ],
            theme: 0,
            night: 0,
            night_mode: false,
            custom_bg: [0xF5, 0xF4, 0xF0],
            custom_fg: [0x3D, 0x3D, 0x3D],
            font: String::new(),
            toc_w: 260.0,
            toc_collapsed: HashSet::new(),
            top: false,
            swipe_back: true,
            zone: 0.10,
            ui_scale: 1.0,
            hl_color: [0x2B, 0x6C, 0xB0],
            hl_style: 0,
            bright: 1.0,
            sys_bright: false,
            anim: 0,
            win: None,
        }
    }
}

impl Settings {
    /// 当前参数恰好等于某档预设时返回它的下标（面板据此高亮）。
    /// 只看预设覆盖的那几项，字号不参与：字号是独立滑条，改字号不该让预设高亮跑掉。
    /// 处于「自定义」状态时一律返回 `None`：数值可能被手调回某一档，
    /// 但用户意图是自定义，面板该高亮「自定义」而不是那一档预设。
    pub fn preset_index(&self) -> Option<usize> {
        if self.typo_custom {
            return None;
        }
        TYPO_PRESETS.iter().position(|p| {
            (p.spacing - self.spacing).abs() < 0.01
                && (p.indent - self.indent).abs() < 0.01
                && (p.para_gap - self.para_gap).abs() < 0.01
                && (p.pad_x - self.pad_x).abs() < PAD_STEP * 0.5
                && (p.pad_y - self.pad_y).abs() < PAD_STEP * 0.5
        })
    }

    /// 套用某档预设：预设里的几项排版参数一次改齐，字号保持用户自己的设置。
    pub fn apply_preset(&mut self, i: usize) {
        let p = match TYPO_PRESETS.get(i) {
            Some(p) => p,
            None => return,
        };
        self.spacing = p.spacing;
        self.indent = p.indent;
        self.para_gap = p.para_gap;
        self.pad_x = p.pad_x;
        self.pad_y = p.pad_y;
        self.typo_custom = false;
    }

    /// 手动改了任意一项排版参数：进入自定义状态，并把当前这套值记下来。
    /// 面板再点「自定义」时恢复的就是这一套。
    pub fn mark_typo_custom(&mut self) {
        self.typo_custom = true;
        self.custom_typo = [self.spacing, self.indent, self.para_gap, self.pad_x, self.pad_y];
    }

    /// 恢复记忆的自定义排版（面板「自定义」按钮）。
    pub fn apply_custom_typo(&mut self) {
        let v = self.custom_typo;
        self.spacing = v[0].clamp(SPACING_MIN, SPACING_MAX);
        self.indent = v[1].clamp(INDENT_MIN, INDENT_MAX);
        self.para_gap = v[2].clamp(PARA_GAP_MIN, PARA_GAP_MAX);
        self.pad_x = v[3].clamp(PAD_X_MIN, PAD_X_MAX);
        self.pad_y = v[4].clamp(PAD_Y_MIN, PAD_Y_MAX);
        self.typo_custom = true;
    }

    /// 实际生效的亮度：系统亮度按钮优先，其次才是亮度滑条的值。
    pub fn effective_bright(&self) -> f32 {
        if self.sys_bright {
            1.0
        } else {
            self.bright.clamp(0.25, 1.0)
        }
    }

    /// 当前生效的主题：夜间模式下走独立的夜间主题表。
    pub fn theme(&self) -> crate::render::theme::Theme {
        if self.night_mode {
            crate::render::theme::night(self.night)
        } else if self.theme as usize >= crate::render::theme::DAY.len() {
            crate::render::theme::custom(self.custom_bg, self.custom_fg)
        } else {
            crate::render::theme::get(self.theme)
        }
    }

    pub fn is_dark(&self) -> bool {
        self.theme().dark
    }

    /// 画布缓存的键：日间/夜间切换、自定义配色也要让画布失效。
    pub fn theme_key(&self) -> u16 {
        if self.night_mode {
            (0x100 | self.night as u16).min(0x1FF)
        } else if self.theme as usize >= crate::render::theme::DAY.len() {
            // 自定义配色：把底色/字色压成 8 位，任一项改动都会换 key。
            let b = self.custom_bg;
            let f = self.custom_fg;
            let mix = ((b[0] as u16 + b[1] as u16 * 3 + b[2] as u16 * 7 + f[0] as u16 * 11
                + f[1] as u16 * 13
                + f[2] as u16 * 17)
                % 128) as u16;
            0x200 | mix
        } else {
            self.theme as u16
        }
    }
}

/// 便携式数据目录：固定放在 exe 所在目录（首次运行从旧的 %APPDATA%\sumire 迁移）。
pub fn data_dir() -> PathBuf {
    static MIGRATE: std::sync::Once = std::sync::Once::new();
    let dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let _ = fs::create_dir_all(&dir);
    let d = dir.clone();
    MIGRATE.call_once(|| migrate_legacy(&d));
    dir
}

fn legacy_dir() -> Option<PathBuf> {
    let base = std::env::var("APPDATA").ok().map(PathBuf::from)?;
    let dir = base.join("sumire");
    if dir.is_dir() {
        Some(dir)
    } else {
        None
    }
}

fn migrate_legacy(dir: &Path) {
    let src = match legacy_dir() {
        Some(s) if s != dir => s,
        _ => return,
    };
    for name in ["settings.txt", "progress.txt", "bookmarks.txt", "library.txt"] {
        let dst = dir.join(name);
        if !dst.exists() {
            let _ = fs::copy(src.join(name), &dst);
        }
    }
    let books = dir.join("books");
    let _ = fs::create_dir_all(&books);
    if let Ok(rd) = fs::read_dir(src.join("books")) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|x| x.eq_ignore_ascii_case("epub")) != Some(true) {
                continue;
            }
            let dst = books.join(e.file_name());
            if !dst.exists() {
                let _ = fs::copy(&p, &dst);
            }
        }
    }
}

pub fn books_dir() -> PathBuf {
    let dir = data_dir().join("books");
    let _ = fs::create_dir_all(&dir);
    dir
}

fn settings_path() -> PathBuf {
    data_dir().join("settings.txt")
}

fn progress_path() -> PathBuf {
    data_dir().join("progress.txt")
}

fn bookmarks_path() -> PathBuf {
    data_dir().join("bookmarks.txt")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bookmark {
    pub chapter: usize,
    pub offset: usize,
    pub label: String,
}

pub struct Bookmarks {
    map: HashMap<String, Vec<Bookmark>>,
}

impl Bookmarks {
    pub fn load() -> Bookmarks {
        let mut map: HashMap<String, Vec<Bookmark>> = HashMap::new();
        if let Ok(txt) = fs::read_to_string(bookmarks_path()) {
            for line in txt.lines() {
                let mut it = line.splitn(4, '|');
                let id = match it.next() {
                    Some(a) if !a.is_empty() => a,
                    _ => continue,
                };
                let ch = it.next().and_then(|v| v.parse::<usize>().ok());
                let off = it.next().and_then(|v| v.parse::<usize>().ok());
                let label = it.next().unwrap_or("").to_string();
                if let (Some(chapter), Some(offset)) = (ch, off) {
                    map.entry(id.to_string()).or_default().push(Bookmark {
                        chapter,
                        offset,
                        label,
                    });
                }
            }
        }
        Bookmarks { map }
    }

    /// 该书签列表（书签面板用）。
    #[allow(dead_code)]
    pub fn list(&self, id: &str) -> &[Bookmark] {
        self.map.get(id).map(|v| v.as_slice()).unwrap_or(&[])
    }

    #[allow(dead_code)]
    pub fn has(&self, id: &str, chapter: usize, offset: usize) -> bool {
        self.list(id)
            .iter()
            .any(|b| b.chapter == chapter && b.offset == offset)
    }

    pub fn add(&mut self, id: &str, chapter: usize, offset: usize, label: String) {
        let label = label.replace('|', " ");
        let v = self.map.entry(id.to_string()).or_default();
        if v
            .iter()
            .any(|b| b.chapter == chapter && b.offset == offset)
        {
            return;
        }
        v.push(Bookmark {
            chapter,
            offset,
            label,
        });
        if v.len() > 200 {
            v.remove(0);
        }
        self.save();
    }

    /// 重绘（改字号 / 窗口尺寸）后页码会变：按当前排版刷新全部书签的文案。
    /// 文案里的章节名也一并刷新（旧版本按章序号臆造的「第 N 章」会被换掉）。
    pub fn relabel(&mut self, id: &str, label: impl Fn(usize, usize) -> String) {
        let mut changed = false;
        if let Some(v) = self.map.get_mut(id) {
            for b in v.iter_mut() {
                let want = label(b.chapter, b.offset).replace('|', " ");
                if want != b.label {
                    b.label = want;
                    changed = true;
                }
            }
        }
        if changed {
            self.save();
        }
    }

    #[allow(dead_code)]
    pub fn remove(&mut self, id: &str, chapter: usize, offset: usize) {
        if let Some(v) = self.map.get_mut(id) {
            v.retain(|b| !(b.chapter == chapter && b.offset == offset));
            if v.is_empty() {
                self.map.remove(id);
            }
            self.save();
        }
    }

    fn save(&self) {
        let mut txt = String::new();
        for (id, list) in &self.map {
            for b in list {
                txt.push_str(&format!(
                    "{id}|{}|{}|{}\n",
                    b.chapter, b.offset, b.label
                ));
            }
        }
        let _ = fs::write(bookmarks_path(), txt);
    }
}

fn highlights_path() -> PathBuf {
    data_dir().join("highlights.txt")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Highlight {
    pub chapter: usize,
    pub start: usize,
    pub end: usize,
    pub note: String,
    /// 该条划线的颜色（添加时在弹窗里选定，逐条记忆）。
    pub color: [u8; 3],
    /// 该条划线的样式：0 直线 / 1 波浪 / 2 点线。
    pub style: u8,
}

/// 划线笔记：按书保存「显示偏移区间 + 附注」，与书签同一持久化口径。
pub struct Highlights {
    map: HashMap<String, Vec<Highlight>>,
}

impl Highlights {
    pub fn load() -> Highlights {
        let mut map: HashMap<String, Vec<Highlight>> = HashMap::new();
        if let Ok(txt) = fs::read_to_string(highlights_path()) {
            for line in txt.lines() {
                let mut it = line.splitn(7, '|');
                let id = match it.next() {
                    Some(a) if !a.is_empty() => a,
                    _ => continue,
                };
                let ch = it.next().and_then(|v| v.parse::<usize>().ok());
                let s = it.next().and_then(|v| v.parse::<usize>().ok());
                let e = it.next().and_then(|v| v.parse::<usize>().ok());
                // 第五段起为「颜色|样式|附注」；旧格式第五段直接是附注，颜色样式用默认值。
                let fifth = it.next().unwrap_or("");
                let color: Vec<u8> = fifth
                    .split(',')
                    .filter_map(|x| x.trim().parse::<u8>().ok())
                    .collect();
                let (color, style, note) = if color.len() == 3 {
                    let style = it.next().and_then(|v| v.parse::<u8>().ok()).unwrap_or(0);
                    let note = it.next().unwrap_or("").to_string();
                    ([color[0], color[1], color[2]], style.min(2), note)
                } else {
                    ([0x2B, 0x6C, 0xB0], 0u8, fifth.to_string())
                };
                if let (Some(chapter), Some(start), Some(end)) = (ch, s, e) {
                    if end > start {
                        map.entry(id.to_string()).or_default().push(Highlight {
                            chapter,
                            start,
                            end,
                            note,
                            color,
                            style,
                        });
                    }
                }
            }
        }
        Highlights { map }
    }

    pub fn list(&self, id: &str) -> &[Highlight] {
        self.map.get(id).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// 当前章节的划线区间（绘制端用），带逐条颜色、样式与是否有笔记。
    pub fn ranges(&self, id: &str, chapter: usize) -> Vec<(usize, usize, [u8; 3], u8, bool)> {
        self.list(id)
            .iter()
            .filter(|h| h.chapter == chapter)
            .map(|h| (h.start, h.end, h.color, h.style, !h.note.is_empty()))
            .collect()
    }

    /// 添加划线；同区间已存在时只更新附注与颜色样式。
    /// 与已有划线重叠时合并成一条（保留原有附注），避免同一段文字叠多条划线。
    pub fn add(
        &mut self,
        id: &str,
        chapter: usize,
        start: usize,
        end: usize,
        note: String,
        color: [u8; 3],
        style: u8,
    ) {
        if end <= start {
            return;
        }
        let note = note.replace(['|', '\n', '\r'], " ");
        let v = self.map.entry(id.to_string()).or_default();
        if let Some(h) = v
            .iter_mut()
            .find(|h| h.chapter == chapter && h.start == start && h.end == end)
        {
            if !note.is_empty() {
                h.note = note;
            }
            h.color = color;
            h.style = style;
            self.save();
            return;
        }
        // 与已有划线有交集就合并成一条（区间取并集，附注保留最长的那条），
        // 避免同一段文字叠出多条互相压盖的划线。
        let (mut start, mut end) = (start, end);
        loop {
            let mut grew = false;
            for h in v.iter() {
                if h.chapter == chapter && h.start < end && start < h.end {
                    if h.start < start {
                        start = h.start;
                        grew = true;
                    }
                    if h.end > end {
                        end = h.end;
                        grew = true;
                    }
                }
            }
            if !grew {
                break;
            }
        }
        let mut kept: Option<(String, [u8; 3], u8)> = None;
        v.retain(|h| {
            let hit = h.chapter == chapter && h.start < end && start < h.end;
            if hit
                && !h.note.is_empty()
                && kept.as_ref().map_or(true, |k| h.note.len() > k.0.len())
            {
                kept = Some((h.note.clone(), h.color, h.style));
            }
            !hit
        });
        let (note, color, style) = match kept {
            Some((old, oc, os)) if note.is_empty() => (old, oc, os),
            _ => (note, color, style),
        };
        v.push(Highlight {
            chapter,
            start,
            end,
            note,
            color,
            style,
        });
        if v.len() > 500 {
            v.remove(0);
        }
        self.save();
    }

    pub fn remove(&mut self, id: &str, chapter: usize, start: usize, end: usize) {
        if let Some(v) = self.map.get_mut(id) {
            v.retain(|h| !(h.chapter == chapter && h.start == start && h.end == end));
            if v.is_empty() {
                self.map.remove(id);
            }
            self.save();
        }
    }

    fn save(&self) {
        let mut txt = String::new();
        for (id, list) in &self.map {
            for h in list {
                txt.push_str(&format!(
                    "{id}|{}|{}|{}|{},{},{}|{}|{}\n",
                    h.chapter, h.start, h.end, h.color[0], h.color[1], h.color[2], h.style, h.note
                ));
            }
        }
        let _ = fs::write(highlights_path(), txt);
    }
}

impl Settings {
    pub fn load() -> Settings {
        let mut s = Settings::default();
        // 主题表版本：旧版日间表末尾有「深色」，现已并入夜间主题表。
        let mut ver = 1u8;
        if let Ok(txt) = fs::read_to_string(settings_path()) {
            for line in txt.lines() {
                let mut it = line.splitn(2, '=');
                let (k, v) = match (it.next(), it.next()) {
                    (Some(k), Some(v)) => (k.trim(), v.trim()),
                    _ => continue,
                };
                match k {
                    "ver" => {
                        if let Ok(x) = v.parse::<u8>() {
                            ver = x;
                        }
                    }
                    "size" => {
                        if let Ok(x) = v.parse::<f32>() {
                            s.size = x.clamp(FONT_SIZE_MIN, FONT_SIZE_MAX);
                        }
                    }
                    "spacing" => {
                        if let Ok(x) = v.parse::<f32>() {
                            s.spacing = x.clamp(SPACING_MIN, SPACING_MAX);
                        }
                    }
                    "indent" => {
                        if let Ok(x) = v.parse::<f32>() {
                            s.indent = x.clamp(INDENT_MIN, INDENT_MAX);
                        }
                    }
                    "para_gap" => {
                        if let Ok(x) = v.parse::<f32>() {
                            s.para_gap = x.clamp(PARA_GAP_MIN, PARA_GAP_MAX);
                        }
                    }
                    "typo_custom" => s.typo_custom = v == "1",
                    "ctypo" => {
                        let t: Vec<f32> = v
                            .split(',')
                            .filter_map(|x| x.trim().parse::<f32>().ok())
                            .collect();
                        if t.len() >= 5 {
                            s.custom_typo = [t[0], t[1], t[2], t[3], t[4]];
                        }
                    }
                    "pad_x" => {
                        if let Ok(x) = v.parse::<f32>() {
                            s.pad_x = x.clamp(PAD_X_MIN, PAD_X_MAX);
                        }
                    }
                    "pad_y" => {
                        if let Ok(x) = v.parse::<f32>() {
                            s.pad_y = x.clamp(PAD_Y_MIN, PAD_Y_MAX);
                        }
                    }
                    "theme" => {
                        if let Ok(x) = v.parse::<u8>() {
                            // 旧版：等于日间表长度代表「自定义」配色，这里先原样收下，
                            // 循环结束后按版本号统一换算（见下面的主题表迁移）。
                            s.theme = x;
                        }
                    }
                    "custom_bg" => {
                        let t: Vec<u8> = v
                            .split(',')
                            .filter_map(|x| x.trim().parse::<u8>().ok())
                            .collect();
                        if t.len() >= 3 {
                            s.custom_bg = [t[0], t[1], t[2]];
                        }
                    }
                    "custom_fg" => {
                        let t: Vec<u8> = v
                            .split(',')
                            .filter_map(|x| x.trim().parse::<u8>().ok())
                            .collect();
                        if t.len() >= 3 {
                            s.custom_fg = [t[0], t[1], t[2]];
                        }
                    }
                    "night" => {
                        if let Ok(x) = v.parse::<u8>() {
                            s.night = x.min(crate::render::theme::NIGHT.len() as u8 - 1);
                        }
                    }
                    "night_mode" => s.night_mode = v == "1",
                    // 旧配置用 dark=1 表示深色主题，按夜间模式接上。
                    "dark" => s.night_mode = v == "1",
                    "top" => s.top = v == "1",
                    "swipe_back" => s.swipe_back = v != "0",
                    "zone" => {
                        if let Ok(x) = v.parse::<f32>() {
                            s.zone = x.clamp(ZONE_MIN, ZONE_MAX);
                        }
                    }
                    "ui_scale" => {
                        if let Ok(x) = v.parse::<f32>() {
                            s.ui_scale = x.clamp(UI_SCALE_MIN, UI_SCALE_MAX);
                        }
                    }
                    "hl_color" => {
                        let t: Vec<u8> = v
                            .split(',')
                            .filter_map(|x| x.trim().parse::<u8>().ok())
                            .collect();
                        if t.len() == 3 {
                            s.hl_color = [t[0], t[1], t[2]];
                        }
                    }
                    "hl_style" => {
                        if let Ok(x) = v.parse::<u8>() {
                            s.hl_style = x.min(2);
                        }
                    }
                    "bright" => {
                        if let Ok(x) = v.parse::<f32>() {
                            s.bright = x.clamp(0.25, 1.0);
                        }
                    }
                    "sys_bright" => s.sys_bright = v == "1",
                    "anim" => {
                        if let Ok(x) = v.parse::<u8>() {
                            s.anim = x.min(2);
                        }
                    }
                    "win" => {
                        let t: Vec<i32> = v
                            .split(',')
                            .filter_map(|x| x.trim().parse::<i32>().ok())
                            .collect();
                        if t.len() == 4 && t[2] >= 200 && t[3] >= 150 {
                            s.win = Some([t[0], t[1], t[2], t[3]]);
                        }
                    }
                    "font" => s.font = v.to_string(),
                    "toc_w" => {
                        if let Ok(x) = v.parse::<f32>() {
                            s.toc_w = x.clamp(180.0, 460.0);
                        }
                    }
                    "toc_collapsed" => {
                        s.toc_collapsed = v
                            .split("||")
                            .map(|x| x.trim())
                            .filter(|x| !x.is_empty())
                            .map(|x| x.to_string())
                            .collect();
                    }
                    _ => {}
                }
            }
        }
        let day_len = crate::render::theme::DAY.len() as u8;
        if ver < 2 {
            // 主题表迁移（v1 → v2）：日间表原来有 9 套，末位是「深色」，
            // 下标 9 才是「自定义」；现在「深色」并到夜间表末位，日间表只剩 8 套。
            if s.theme >= 9 {
                s.theme = day_len;
            } else if s.theme == 8 {
                s.night_mode = true;
                s.night = crate::render::theme::NIGHT.len() as u8 - 1;
                s.theme = 0;
            }
        }
        s.theme = s.theme.min(day_len);
        s.night = s.night.min(crate::render::theme::NIGHT.len() as u8 - 1);
        if ver < 7 {
            // 边距重标（v6 → v7）：v6 的上下边距是「从行盒顶算起」的，行顶上方
            // 还有半个行距的空隙，页顶实际比左右宽出一档（看着就是上下不平均）。
            // v7 改成与左右同一口径（墨迹到页边的距离），预设档位也随之等宽。
            // 旧值无法判断用户当初的意图，直接回到默认档位。
            let d = Settings::default();
            s.pad_x = d.pad_x;
            s.pad_y = d.pad_y;
        }
        s
    }

    pub fn save(&self) {
        let mut keys: Vec<&String> = self.toc_collapsed.iter().collect();
        keys.sort();
        let collapsed: Vec<&str> = keys.into_iter().map(|s| s.as_str()).collect();
        let win = match self.win {
            Some([x, y, w, h]) => format!("{x},{y},{w},{h}"),
            None => String::new(),
        };
        let txt = format!(
            "ver=7\nsize={}\nspacing={}\nindent={}\npara_gap={}\nctypo={},{},{},{},{}\ntypo_custom={}\npad_x={}\npad_y={}\ntheme={}\nnight={}\nnight_mode={}\ncustom_bg={},{},{}\ncustom_fg={},{},{}\ntop={}\nswipe_back={}\nzone={}\nui_scale={}\nhl_color={},{},{}\nhl_style={}\nbright={}\nsys_bright={}\nanim={}\nwin={}\nfont={}\ntoc_w={}\ntoc_collapsed={}\n",
            self.size,
            self.spacing,
            self.indent,
            self.para_gap,
            self.custom_typo[0],
            self.custom_typo[1],
            self.custom_typo[2],
            self.custom_typo[3],
            self.custom_typo[4],
            if self.typo_custom { 1 } else { 0 },
            self.pad_x,
            self.pad_y,
            self.theme,
            self.night,
            if self.night_mode { 1 } else { 0 },
            self.custom_bg[0],
            self.custom_bg[1],
            self.custom_bg[2],
            self.custom_fg[0],
            self.custom_fg[1],
            self.custom_fg[2],
            if self.top { 1 } else { 0 },
            if self.swipe_back { 1 } else { 0 },
            self.zone,
            self.ui_scale,
            self.hl_color[0],
            self.hl_color[1],
            self.hl_color[2],
            self.hl_style,
            self.bright,
            if self.sys_bright { 1 } else { 0 },
            self.anim,
            win,
            self.font,
            self.toc_w,
            collapsed.join("||")
        );
        let _ = fs::write(settings_path(), txt);
    }
}

pub struct Progress {
    map: HashMap<String, (usize, usize, f32)>,
}

impl Progress {
    pub fn load() -> Progress {
        let mut map = HashMap::new();
        if let Ok(txt) = fs::read_to_string(progress_path()) {
            for line in txt.lines() {
                let mut it = line.split('|');
                let id = match it.next() {
                    Some(a) if !a.is_empty() => a,
                    _ => continue,
                };
                let ch = it.next().and_then(|v| v.parse::<usize>().ok());
                let off = it.next().and_then(|v| v.parse::<usize>().ok());
                let pct = it.next().and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
                if let (Some(ch), Some(off)) = (ch, off) {
                    map.insert(id.to_string(), (ch, off, pct.clamp(0.0, 1.0)));
                }
            }
        }
        Progress { map }
    }

    pub fn get(&self, id: &str) -> Option<(usize, usize)> {
        self.map.get(id).map(|v| (v.0, v.1))
    }

    pub fn percent(&self, id: &str) -> Option<f32> {
        self.map.get(id).map(|v| v.2)
    }

    pub fn set(&mut self, id: &str, chapter: usize, offset: usize, percent: f32) {
        self.map
            .insert(id.to_string(), (chapter, offset, percent.clamp(0.0, 1.0)));
        self.save();
    }

    fn save(&self) {
        let mut txt = String::new();
        for (id, (ch, off, pct)) in &self.map {
            txt.push_str(&format!("{id}|{ch}|{off}|{pct:.4}\n"));
        }
        let _ = fs::write(progress_path(), txt);
    }
}

pub fn copy_into_library(src: &Path) -> Option<PathBuf> {
    let name = src.file_name()?.to_os_string();
    let dst = books_dir().join(name);
    if src == dst {
        return Some(dst);
    }
    if fs::copy(src, &dst).is_ok() {
        Some(dst)
    } else {
        Some(src.to_path_buf())
    }
}