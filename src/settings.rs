//! 设置与进度持久化（纯文本键值，避免引入 serde）。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const FONT_SIZE_MIN: f32 = 8.0;
pub const FONT_SIZE_MAX: f32 = 24.0;
/// 阅读亮度：0.25..=1.0 压暗，1.0..=1.5 提亮（叠白蒙层）。
pub const BRIGHT_MIN: f32 = 0.25;
pub const BRIGHT_MAX: f32 = 1.0;
/// 行距（字身行高的倍数）。小于 1 时压缩行高：字身行高（ascent + descent）
/// 比字形墨迹高出一截，压到墨迹高度之前都不会叠字，所以 1 以下还有可压空间
/// （真正的下限由排版按墨迹高度兜底，见 `layout::LineBuilder::finish_line`）。
pub const SPACING_MIN: f32 = 0.5;
pub const SPACING_MAX: f32 = 3.0;
/// 首行缩进（全角字符个数）。
pub const INDENT_MIN: f32 = 0.0;
pub const INDENT_MAX: f32 = 3.0;
/// 段距（段落分隔空行高度的倍数，1.0 为默认）。
pub const PARA_GAP_MIN: f32 = 0.5;
pub const PARA_GAP_MAX: f32 = 2.5;
/// 左右页边距（逻辑像素）。文本到页边的距离是排版属性，不随窗口 / 设备屏幕变化。
/// 上下左右共用同一区间：边距只有一个含义「墨迹到页边的距离」，四边才能调成一样宽。
pub const PAD_X_MIN: f32 = 8.0;
pub const PAD_X_MAX: f32 = 96.0;
/// 页眉 / 页脚文字带的占位高度（逻辑像素）：章节名 13px 贴在页顶 2px、
/// 页码与时间电量 11px 贴在页底 6px，墨迹各占约 15 / 17px，再留 7px 呼吸间距。
/// 正文边距压到这个值以下时，页眉页脚会按边距余量淡出（见 `page_overlay`），
/// 不再硬画到正文上。
pub const PAGE_BAND: f32 = 24.0;
/// 上下页边距（逻辑像素）。下限不再绑页眉页脚带：带里放不下就淡出页眉页脚。
pub const PAD_Y_MIN: f32 = 8.0;
pub const PAD_Y_MAX: f32 = 96.0;
/// 拖动边距滑条时的量化步长（1px），避免连续浮点值与预设的近似判定打架。
pub const PAD_STEP: f32 = 1.0;
pub const ZONE_MIN: f32 = 0.05;
pub const ZONE_MAX: f32 = 0.50;

/// 一套排版预设：行距 / 首行缩进 / 段距 / 左右边距 / 上下边距。
/// 预设只是把这几项参数一次性套上去，落盘仍然是各字段自己的值。
/// 行距 / 缩进 / 段距取自 参考阅读器的排版资源（`theme_layout_phone35*.xml`：
/// `LineSpace` / `IndentChar` / `SectSpace`）：
/// - 行距 = 1 + `LineSpace`（参考阅读器的行间距是「在字高之外额外加的比例」）
/// - 段距 = `SectSpace`（段距本身按行高倍数计）
/// 边距不照搬 参考阅读器的 `Padding` + `Margin`：那套值是按设备屏幕宽度归一化的
/// （phone35 合计 0.18、pad70 0.27、pad100 0.32），照搬到桌面窗口后正文会被
/// 挤成窄条，且窗口越宽越窄。文本到页边的距离是排版属性，用固定逻辑像素，
/// 三档只体现「紧凑 < 标准 < 宽松」的相对关系。
/// 字号不在预设里：参考阅读器的样式资源只有上面这几项，字号是独立的滑条，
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

/// 三档默认排版，分别对应 参考阅读器的「网文 / 默认 / 清爽」三套样式。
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
/// 自定义排版方案的槽位数（最多 3 套）。
pub const TYPO_SLOTS: usize = 3;

/// 一套自定义排版方案：与三档预设同口径的五项参数 + 一个显示名。
/// 预设是写死的档位，这里是用户自己存下来的几套值，切着用。
#[derive(Clone, Debug)]
pub struct TypoScheme {
    /// 槽位是否已经存过方案（空槽在面板上不显示）。
    pub used: bool,
    pub name: String,
    pub spacing: f32,
    pub indent: f32,
    pub para_gap: f32,
    pub pad_x: f32,
    pub pad_y: f32,
}

impl Default for TypoScheme {
    fn default() -> Self {
        TypoScheme {
            used: false,
            name: String::new(),
            spacing: TYPO_PRESETS[1].spacing,
            indent: TYPO_PRESETS[1].indent,
            para_gap: TYPO_PRESETS[1].para_gap,
            pad_x: TYPO_PRESETS[1].pad_x,
            pad_y: TYPO_PRESETS[1].pad_y,
        }
    }
}

/// 自定义主题槽数（日间 / 夜间各 3 个）。
pub const THEME_SLOTS: usize = 3;

/// 一套自定义主题：底色 + 字色；空槽不显示。
#[derive(Clone, Copy, Debug)]
pub struct ThemeSlot {
    pub used: bool,
    pub bg: [u8; 3],
    pub fg: [u8; 3],
}

impl Default for ThemeSlot {
    fn default() -> Self {
        ThemeSlot {
            used: false,
            bg: [0xF5, 0xF4, 0xF0],
            fg: [0x3D, 0x3D, 0x3D],
        }
    }
}

/// 自定义主题可选的底色 / 字色色板（与排版方案一样按槽保存；面板另有自选 HSV 取色）。
pub const THEME_BG_PALETTE: [[u8; 3]; 12] = [
    [0xFF, 0xFF, 0xFF],
    [0xF5, 0xF4, 0xF0],
    [0xCC, 0xE8, 0xCF],
    [0xD2, 0xC5, 0xA2],
    [0xF2, 0xE8, 0xD5],
    [0xE3, 0xEC, 0xF2],
    [0x00, 0x16, 0x22],
    [0x1E, 0x1E, 0x1E],
    [0x00, 0x00, 0x00],
    [0x0F, 0x1F, 0x1A],
    [0x1E, 0x16, 0x10],
    [0x1A, 0x10, 0x26],
];
pub const THEME_FG_PALETTE: [[u8; 3]; 12] = [
    [0x22, 0x22, 0x22],
    [0x3D, 0x3D, 0x3D],
    [0x33, 0x33, 0x33],
    [0x3A, 0x34, 0x2B],
    [0x20, 0x43, 0x53],
    [0xC9, 0xD6, 0xE8],
    [0xE4, 0xE4, 0xE4],
    [0xC8, 0xC8, 0xC8],
    [0x9A, 0x9A, 0x9A],
    [0xA3, 0xC4, 0xB2],
    [0xCD, 0xBB, 0xA0],
    [0xB2, 0x49, 0x97],
];

/// 书架列数范围（「我的 → 书架列数」可调；默认 3 列）。
pub const SHELF_COLS_MIN: u8 = 2;
pub const SHELF_COLS_MAX: u8 = 6;
pub const SHELF_COLS_DEFAULT: u8 = 3;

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
    /// 用户自己存下来的自定义排版方案（固定 3 个槽位，`used` 区分空槽）。
    pub typo_slots: Vec<TypoScheme>,
    /// 设置面板上次停在那一页：下次打开直接落在这一页，不用每次从第一页翻。
    pub panel_page: u8,
    /// 日间主题下标（`theme::DAY` 的顺序，与夜间主题互不影响）；
    /// 取 `theme::DAY.len()` 表示使用自定义配色。
    pub theme: u8,
    /// 夜间主题下标（`theme::NIGHT` 的顺序）；等于表长表示「自定义」。
    pub night: u8,
    /// 是否处于夜间模式：按钮在日间 / 夜间主题之间切换。
    pub night_mode: bool,
    /// 日间「自定义」主题的底色与字色（RGB）；与夜间自定义分开保存。
    pub custom_bg: [u8; 3],
    pub custom_fg: [u8; 3],
    /// 夜间「自定义」主题的底色与字色（RGB）。
    pub custom_nbg: [u8; 3],
    pub custom_nfg: [u8; 3],
    /// 书架列数（默认 3 列，可在「我的」里调，2..=6）。
    pub shelf_cols: u8,
    /// 内存控制档位：0 自动 / 1 省内存 / 2 均衡 / 3 大内存（可在「我的」里切换）。
    pub mem_mode: u8,
    /// 自定义主题槽（日间 / 夜间各 3 个），与排版方案一样按槽保存。
    pub theme_slots_day: Vec<ThemeSlot>,
    pub theme_slots_night: Vec<ThemeSlot>,
    /// 自定义配色面板正在编辑的槽位（0..3）。
    pub theme_slot: u8,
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
    /// 桌面端无标题栏模式：隐藏系统标题栏，只保留可拖动调整大小的边框。
    pub borderless: bool,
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
            typo_slots: vec![TypoScheme::default(); TYPO_SLOTS],
            panel_page: 0,
            theme: 0,
            // 夜间默认是第 2 位「蓝底浅字」。
            night: 1,
            night_mode: false,
            custom_bg: [0xF5, 0xF4, 0xF0],
            custom_fg: [0x3D, 0x3D, 0x3D],
            custom_nbg: [0x1E, 0x1E, 0x1E],
            custom_nfg: [0xC8, 0xC8, 0xC8],
            shelf_cols: SHELF_COLS_DEFAULT,
            mem_mode: 0,
            theme_slots_day: vec![ThemeSlot::default(); THEME_SLOTS],
            theme_slots_night: vec![ThemeSlot::default(); THEME_SLOTS],
            theme_slot: 0,
            font: String::new(),
            toc_w: 260.0,
            toc_collapsed: HashSet::new(),
            top: false,
            swipe_back: true,
            zone: 0.10,
            ui_scale: 1.0,
            hl_color: [0xFF, 0x72, 0x00],
            hl_style: 0,
            bright: 1.0,
            sys_bright: false,
            anim: 0,
            win: None,
            borderless: false,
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

    /// 存一套自定义排版方案到第 `i` 个槽位（当前五项参数原样存下）。
    /// 空槽自动取「方案N」这类名字，之后面板第三排按名字列出。
    pub fn save_typo_slot(&mut self, i: usize) -> bool {
        let s = match self.typo_slots.get_mut(i) {
            Some(s) => s,
            None => return false,
        };
        if s.name.trim().is_empty() {
            s.name = format!("方案{}", i + 1);
        }
        s.used = true;
        s.spacing = self.spacing;
        s.indent = self.indent;
        s.para_gap = self.para_gap;
        s.pad_x = self.pad_x;
        s.pad_y = self.pad_y;
        true
    }

    /// 套用第 `i` 个槽位里的方案；同时把它记成「自定义」的记忆值。
    pub fn apply_typo_slot(&mut self, i: usize) -> bool {
        let s = match self.typo_slots.get(i) {
            Some(s) if s.used => s,
            _ => return false,
        };
        let (spacing, indent, para_gap, pad_x, pad_y) =
            (s.spacing, s.indent, s.para_gap, s.pad_x, s.pad_y);
        self.spacing = spacing.clamp(SPACING_MIN, SPACING_MAX);
        self.indent = indent.clamp(INDENT_MIN, INDENT_MAX);
        self.para_gap = para_gap.clamp(PARA_GAP_MIN, PARA_GAP_MAX);
        self.pad_x = pad_x.clamp(PAD_X_MIN, PAD_X_MAX);
        self.pad_y = pad_y.clamp(PAD_Y_MIN, PAD_Y_MAX);
        self.custom_typo = [self.spacing, self.indent, self.para_gap, self.pad_x, self.pad_y];
        self.typo_custom = true;
        true
    }

    /// 清空第 `i` 个槽位（名字一并抹掉，下次存进来重新起名）。
    pub fn clear_typo_slot(&mut self, i: usize) {
        if let Some(s) = self.typo_slots.get_mut(i) {
            *s = TypoScheme::default();
        }
    }

    /// 槽位显示名（空槽返回 None）。
    pub fn typo_slot_name(&self, i: usize) -> Option<&str> {
        self.typo_slots
            .get(i)
            .filter(|s| s.used)
            .map(|s| s.name.as_str())
    }

    /// 当前排版是否恰好等于第 `i` 个方案（面板据此高亮那个方案名）。
    pub fn matches_typo_slot(&self, i: usize) -> bool {
        match self.typo_slots.get(i) {
            Some(s) if s.used => {
                (s.spacing - self.spacing).abs() < 0.01
                    && (s.indent - self.indent).abs() < 0.01
                    && (s.para_gap - self.para_gap).abs() < 0.01
                    && (s.pad_x - self.pad_x).abs() < PAD_STEP * 0.5
                    && (s.pad_y - self.pad_y).abs() < PAD_STEP * 0.5
            }
            _ => false,
        }
    }

    /// 实际生效的亮度：系统亮度按钮优先，其次才是亮度滑条的值。
    pub fn effective_bright(&self) -> f32 {
        if self.sys_bright {
            1.0
        } else {
            self.bright.clamp(BRIGHT_MIN, BRIGHT_MAX)
        }
    }

    /// 当前生效的主题：夜间模式下走独立的夜间主题表，自定义配色日间 / 夜间各存一套。
    pub fn theme(&self) -> crate::render::theme::Theme {
        let (bg, fg) = self.custom_colors(self.night_mode);
        if self.night_mode {
            if self.night as usize >= crate::render::theme::NIGHT.len() {
                crate::render::theme::custom(bg, fg, true)
            } else {
                crate::render::theme::night(self.night)
            }
        } else if self.theme as usize >= crate::render::theme::DAY.len() {
            crate::render::theme::custom(bg, fg, false)
        } else {
            crate::render::theme::get(self.theme)
        }
    }

    /// 当前模式下「自定义主题」的底色与字色（日间 / 夜间分开保存）。
    pub fn custom_colors(&self, night: bool) -> ([u8; 3], [u8; 3]) {
        if night {
            (self.custom_nbg, self.custom_nfg)
        } else {
            (self.custom_bg, self.custom_fg)
        }
    }

    /// 改当前模式的自定义配色并立刻切到「自定义」主题（即时预览用）。
    pub fn set_custom(&mut self, night: bool, bg: [u8; 3], fg: [u8; 3]) {
        if night {
            self.custom_nbg = bg;
            self.custom_nfg = fg;
            self.night = crate::render::theme::NIGHT.len() as u8;
        } else {
            self.custom_bg = bg;
            self.custom_fg = fg;
            self.theme = crate::render::theme::DAY.len() as u8;
        }
    }

    /// 当前模式下自定义主题的槽表。
    pub fn theme_slots(&self, night: bool) -> &[ThemeSlot] {
        if night {
            &self.theme_slots_night
        } else {
            &self.theme_slots_day
        }
    }

    /// 把第 `i` 个自定义槽套用到当前模式（并记成当前自定义配色）。
    pub fn apply_theme_slot(&mut self, i: usize) -> bool {
        let night = self.night_mode;
        let s = match self.theme_slots(night).get(i) {
            Some(s) if s.used => *s,
            _ => return false,
        };
        self.set_custom(night, s.bg, s.fg);
        self.theme_slot = i as u8;
        true
    }

    /// 当前面板里选的颜色存进第 `i` 个自定义槽（日间 / 夜间各存各的）。
    pub fn save_theme_slot(&mut self, i: usize, bg: [u8; 3], fg: [u8; 3]) {
        let night = self.night_mode;
        let slots = if night { &mut self.theme_slots_night } else { &mut self.theme_slots_day };
        if slots.len() < THEME_SLOTS {
            slots.resize(THEME_SLOTS, ThemeSlot::default());
        }
        if let Some(s) = slots.get_mut(i) {
            s.used = true;
            s.bg = bg;
            s.fg = fg;
        }
    }

    pub fn is_dark(&self) -> bool {
        self.theme().dark
    }

    /// 画布缓存的键：日间/夜间切换、自定义配色（日 / 夜各自）改动都要让画布失效。
    pub fn theme_key(&self) -> u16 {
        let mix = |b: [u8; 3], f: [u8; 3]| -> u16 {
            ((b[0] as u16 + b[1] as u16 * 3 + b[2] as u16 * 7 + f[0] as u16 * 11 + f[1] as u16 * 13 + f[2] as u16 * 17) % 128) as u16
        };
        if self.night_mode {
            if self.night as usize >= crate::render::theme::NIGHT.len() {
                0x300 | mix(self.custom_nbg, self.custom_nfg)
            } else {
                0x100 | self.night as u16
            }
        } else if self.theme as usize >= crate::render::theme::DAY.len() {
            0x200 | mix(self.custom_bg, self.custom_fg)
        } else {
            self.theme as u16
        }
    }
}

/// 便携式数据目录：桌面固定放在 exe 所在目录（首次运行从旧的 %APPDATA%\sumire 迁移）；
/// Android 用应用私有目录。具体路径由 [`crate::paths::data_root`] 决定。
pub fn data_dir() -> PathBuf {
    static MIGRATE: std::sync::Once = std::sync::Once::new();
    let dir = crate::paths::data_root();
    let d = dir.clone();
    MIGRATE.call_once(|| {
        migrate_legacy(&d);
        ensure_layout(&d);
        migrate_legacy_data_files(&d);
    });
    dir
}

// ---------------- 统一数据文件（settings.txt 之外的用户数据） ----------------
/// 除用户设置 `settings.txt` 外，书架 / 进度 / 书签 / 划线笔记 / 页码缓存统一存进这一份文件，
/// 带版本头与分节；旧版本零散 txt 首次启动时自动合并并清理，备份 / 恢复只需要搬 `settings.txt` + `data.txt`。
const DATA_FILE: &str = "data.txt";
const LEGACY_DATA_FILES: [(&str, &str); 7] = [
    ("library", "library.txt"),
    ("refs", "refs.txt"),
    ("folders", "folders.txt"),
    ("progress", "progress.txt"),
    ("pages", "pages.txt"),
    ("bookmarks", "bookmarks.txt"),
    ("highlights", "highlights.txt"),
];
const SECTION_MARK: char = '\u{1e}';

fn parse_data_sections(txt: &str) -> BTreeMap<String, String> {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    let mut cur: Option<String> = None;
    for line in txt.lines() {
        if let Some(name) = line.strip_prefix(SECTION_MARK) {
            let name = name.trim().to_string();
            map.entry(name.clone()).or_default();
            cur = Some(name);
        } else if let Some(c) = &cur {
            if let Some(v) = map.get_mut(c) {
                v.push_str(line);
                v.push('\n');
            }
        }
    }
    map
}

fn serialize_data_sections(secs: &BTreeMap<String, String>) -> String {
    let mut out = String::from("sumire-data 1\n");
    for (name, body) in secs {
        out.push(SECTION_MARK);
        out.push_str(name);
        out.push('\n');
        for line in body.lines() {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn read_sections_from(dir: &Path) -> BTreeMap<String, String> {
    fs::read_to_string(dir.join(DATA_FILE))
        .map(|t| parse_data_sections(&t))
        .unwrap_or_default()
}

fn write_sections_to(dir: &Path, secs: &BTreeMap<String, String>) {
    let _ = fs::create_dir_all(dir);
    let txt = serialize_data_sections(secs);
    let dst = dir.join(DATA_FILE);
    let tmp = dir.join("data.txt.tmp");
    if fs::write(&tmp, &txt).is_ok() {
        if fs::rename(&tmp, &dst).is_err() {
            let _ = fs::write(&dst, &txt);
            let _ = fs::remove_file(&tmp);
        }
    } else {
        let _ = fs::write(&dst, txt);
    }
}

/// 首次启用 data.txt：把旧版零散 txt 合并进去并删除旧文件（旧数据不丢）。
fn migrate_legacy_data_files(dir: &Path) {
    let dst = dir.join(DATA_FILE);
    if dst.exists() {
        for (_, file) in LEGACY_DATA_FILES {
            let p = dir.join(file);
            if p.is_file() {
                let _ = fs::remove_file(p);
            }
        }
        return;
    }
    let mut secs: BTreeMap<String, String> = BTreeMap::new();
    let mut any = false;
    for (sec, file) in LEGACY_DATA_FILES {
        if let Ok(txt) = fs::read_to_string(dir.join(file)) {
            if !txt.trim().is_empty() {
                secs.insert(sec.to_string(), txt);
                any = true;
            }
        }
    }
    if any {
        write_sections_to(dir, &secs);
        for (_, file) in LEGACY_DATA_FILES {
            let p = dir.join(file);
            if p.is_file() {
                let _ = fs::remove_file(p);
            }
        }
    }
}

/// 读取 data.txt 的一个分区（不存在时回退旧同名 txt，兼容未迁移环境）。
pub fn store_read(name: &str) -> String {
    let dir = data_dir();
    let secs = read_sections_from(&dir);
    if let Some(v) = secs.get(name) {
        return v.clone();
    }
    let legacy = LEGACY_DATA_FILES
        .iter()
        .find(|(sec, _)| *sec == name)
        .map(|(_, f)| *f)
        .unwrap_or("");
    if !legacy.is_empty() {
        if let Ok(t) = fs::read_to_string(dir.join(legacy)) {
            return t;
        }
    }
    String::new()
}

/// 写入 data.txt 的一个分区（原子替换整份 data.txt，保留其它分区）。
pub fn store_write(name: &str, content: &str) {
    let dir = data_dir();
    let mut secs = read_sections_from(&dir);
    if content.is_empty() {
        secs.remove(name);
    } else {
        secs.insert(name.to_string(), content.to_string());
    }
    write_sections_to(&dir, &secs);
}

/// 清空 data.txt 的一个分区（测试重置用）。
pub fn store_clear(name: &str) {
    store_write(name, "");
}

/// 用户可见目录：能自己往里放字体、也能把备份拷出来 / 拷回去的地方。
///
/// 桌面就是数据目录本身；Android 的数据目录是应用私有的
/// （`/data/data/<包名>/files`，不 root 根本进不去），所以改用 SD 卡根目录下的
/// `/storage/emulated/0/sumire-epub-rs`（和同类海外阅读器一样的位置，文件管理器里直接能打开）。
/// 这需要「所有文件访问」权限；还没授权时退回应用的外部私有目录
/// `/storage/emulated/0/Android/data/<包名>/files`，保证功能不崩。
pub fn user_dir() -> PathBuf {
    let dir = user_root(&data_dir());
    let _ = fs::create_dir_all(&dir);
    dir
}

/// 可见目录的纯计算版本：`data_dir()` 的初始化回调里不能反过来调 `data_dir()`
/// （`Once::call_once` 重入会死锁），所以这里只依赖传入的路径。
fn user_root(data: &Path) -> PathBuf {
    #[cfg(target_os = "android")]
    {
        if let Some(d) = crate::paths::android_public_root() {
            return d;
        }
        if let Some(d) = crate::paths::android_external_root() {
            return d;
        }
    }
    data.to_path_buf()
}

/// 建用户可见目录里的子目录与说明文件（`fonts/`、`backup/`、`books/`、`log/`）。
fn ensure_user_dirs(user: &Path) {
    let _ = fs::create_dir_all(user);
    for name in ["fonts", "backup", "books", "log"] {
        let _ = fs::create_dir_all(user.join(name));
    }
    let readme = user.join("README.txt");
    if !readme.exists() {
        let _ = fs::write(
            readme,
            "Sumire 数据目录\n\
             \n\
             fonts/    把 .ttf / .otf / .ttc 放进来，重启后在「设置 → 字体」里选用。\n\
             backup/   「设置 → 数据备份」生成的备份目录，也可以把它拷到别的设备。\n\
             books/    旧版本导入时拷贝进来的书（现在导入不再拷贝，只登记原路径）。\n\
             log/      真机排障日志（sumire_debug.log），反馈问题时可把这个文件发出来。\n\
             \n\
             书放在哪个目录都行：在书架里点右上角 ＋ 按路径导入，或从扫描列表里勾选。\n\
             导入只登记路径，不会复制文件，也不会改动你的原始文件。\n",
        );
    }
}

/// 启动时把目录结构一次性建好，并写一份说明。
///
/// 懒加载（用到才建目录）在桌面上没问题，但在安卓上会让用户「打开文件管理器
/// 什么都看不到」：数据目录是私有的，只有用户可见目录能看见，而它平时不建。
/// 这里主动建 `fonts/`、`backup/`、`books/`，再放一份 README 说明用法。
fn ensure_layout(dir: &Path) {
    let _ = fs::create_dir_all(dir);
    for name in ["books", "covers", "fonts"] {
        let _ = fs::create_dir_all(dir.join(name));
    }
    let user = user_root(dir);
    ensure_user_dirs(&user);
    // 安卓上旧版把字体 / 备份放在外部私有目录，那里也继续建着，
    // 用户之前放进去的文件不会「消失」（这个目录不需要存储权限，总能建）。
    #[cfg(target_os = "android")]
    if let Some(ext) = crate::paths::android_external_root() {
        if ext != user {
            ensure_user_dirs(&ext);
        }
    }
}

/// 授权「所有文件访问」之后再补建一次用户可见目录。
///
/// 启动瞬间往往还没授权，`/storage/emulated/0/sumire-epub-rs` 那时建不出来；
/// 等用户在系统授权页点完返回（`resumed`）后调这里，把公共根目录和 `fonts/`、`backup/` 建出来。
pub fn ensure_user_layout() {
    let data = data_dir();
    let user = user_root(&data);
    ensure_user_dirs(&user);
}

/// 用户字体目录（可见的那个）：安卓上是 `/storage/emulated/0/sumire-epub-rs/fonts`
/// （没授权时退回外部私有目录的 fonts），桌面就是数据目录下的 fonts。
pub fn user_fonts_dir() -> PathBuf {
    let dir = user_dir().join("fonts");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// 需要加载的用户字体目录。内部与可见目录都登记：老版本把字体放在数据目录里、
/// 或放在外部私有目录里，直接换路径会让这些字体「消失」。
pub fn fonts_dirs() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    let mut add = |d: PathBuf| {
        if !v.contains(&d) {
            v.push(d);
        }
    };
    for d in [fonts_dir(), user_fonts_dir()] {
        add(d);
    }
    #[cfg(target_os = "android")]
    if let Some(ext) = crate::paths::android_external_root() {
        add(ext.join("fonts"));
    }
    v
}

/// 备份目录：放在用户可见目录下，方便拷出来。
pub fn backup_root() -> PathBuf {
    let dir = user_dir().join("backup");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// 只计算展示路径、不做任何目录创建 / 文件系统调用（供「设置」页每帧绘制使用）。
pub fn backup_display() -> PathBuf {
    user_root(&data_dir()).join("backup")
}

/// 同 `fonts_dirs().first()` 的纯路径版本：首项恒为数据目录下的 fonts，不创建目录。
pub fn first_fonts_display() -> PathBuf {
    data_dir().join("fonts")
}

/// 备份需要复制的文件 / 目录（不含 books：导入不再拷贝，书本体不在数据目录里）。
/// 用户数据只有两份：settings.txt（设置） + data.txt（书架/进度/书签/笔记/页码，分节存放）。
const BACKUP_FILES: [&str; 2] = ["settings.txt", "data.txt"];
const BACKUP_DIRS: [&str; 2] = ["covers", "fonts"];

/// 做一份备份，返回备份目录。
///
/// 用目录而不是 zip：手机上没有解压工具时 zip 只能干瞪眼，而目录可以直接
/// 用文件管理器逐个看、逐个拷。封面与字体都是小文件，体积不是问题。
pub fn backup_now() -> Result<PathBuf, String> {
    let base = local_stamp();
    let root = backup_root();
    let mut stamp = base.clone();
    let mut dir = root.join(&stamp);
    // 同一秒内点两次备份时追加 -2 / -3，避免落进同一个目录互相覆盖。
    let mut seq = 2u32;
    while dir.exists() {
        stamp = format!("{base}-{seq}");
        dir = root.join(&stamp);
        seq += 1;
    }
    fs::create_dir_all(&dir).map_err(|e| format!("建备份目录失败：{e}"))?;
    let src = data_dir();
    for name in BACKUP_FILES {
        let from = src.join(name);
        if from.is_file() {
            fs::copy(&from, dir.join(name)).map_err(|e| format!("复制 {name} 失败：{e}"))?;
        }
    }
    for name in BACKUP_DIRS {
        if name == "fonts" {
            // 字体可能在内部数据目录 / 公共根目录 / 旧的外部私有目录，逐个收进来。
            let mut dirs = vec![src.join(name)];
            for d in fonts_dirs() {
                if !dirs.contains(&d) {
                    dirs.push(d);
                }
            }
            for from in dirs {
                if from.is_dir() {
                    copy_tree(&from, &dir.join(name))?;
                }
            }
        } else {
            let from = src.join(name);
            if from.is_dir() {
                copy_tree(&from, &dir.join(name))?;
            }
        }
    }
    Ok(dir)
}

/// 已有备份，按时间倒序（目录名就是时间戳）。
pub fn backups() -> Vec<(String, PathBuf)> {
    let mut v: Vec<(String, PathBuf)> = Vec::new();
    let rd = match fs::read_dir(backup_root()) {
        Ok(r) => r,
        Err(_) => return v,
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            let name = e.file_name().to_string_lossy().to_string();
            v.push((name, p));
        }
    }
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v
}

/// 从某个备份目录还原：覆盖数据目录里的同名文件，封面与字体合并进来。
///
/// 只覆盖这几类数据，不动书库目录里的书本身。
pub fn restore_from(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err("备份目录不存在".to_string());
    }
    let dst = data_dir();
    if dir.join(DATA_FILE).is_file() {
        for name in BACKUP_FILES {
            let from = dir.join(name);
            if from.is_file() {
                fs::copy(&from, dst.join(name)).map_err(|e| format!("还原 {name} 失败：{e}"))?;
            }
        }
    } else {
        // 兼容旧版备份（settings + 零散 txt）：还原旧文件后合并成 data.txt。
        for file in ["settings.txt", "library.txt", "refs.txt", "folders.txt", "progress.txt", "pages.txt", "bookmarks.txt", "highlights.txt"] {
            let from = dir.join(file);
            if from.is_file() {
                fs::copy(&from, dst.join(file)).map_err(|e| format!("还原 {file} 失败：{e}"))?;
            }
        }
        let _ = fs::remove_file(dst.join(DATA_FILE));
        migrate_legacy_data_files(&dst);
    }
    for name in BACKUP_DIRS {
        let from = dir.join(name);
        if from.is_dir() {
            copy_tree(&from, &dst.join(name))?;
        }
        // 字体还原到用户可见目录，方便继续往里放新字体。
        if name == "fonts" && from.is_dir() {
            let to = user_fonts_dir();
            if to != dst.join(name) {
                copy_tree(&from, &to)?;
            }
        }
    }
    Ok(())
}

/// 备份目录名：本地日期时间精确到秒（`2026-12-25 20-34-27`）。
/// Windows 文件名不能含冒号，所以时/分/秒之间用 `-`；固定宽度 ISO 顺序，
/// 直接按目录名倒序就是最新备份在前。
fn local_stamp() -> String {
    let (y, mo, d, h, mi, s) = local_now_ymdhms();
    format!("{y:04}-{mo:02}-{d:02} {h:02}-{mi:02}-{s:02}")
}

#[cfg(windows)]
fn local_now_ymdhms() -> (i32, u32, u32, u32, u32, u32) {
    #[repr(C)]
    struct WinSystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    extern "system" {
        fn GetLocalTime(lp_system_time: *mut WinSystemTime);
    }
    let mut t = WinSystemTime {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    unsafe { GetLocalTime(&mut t) };
    (t.year as i32, t.month as u32, t.day as u32, t.hour as u32, t.minute as u32, t.second as u32)
}

#[cfg(target_os = "android")]
fn local_now_ymdhms() -> (i32, u32, u32, u32, u32, u32) {
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return utc_now_ymdhms();
        }
        (
            tm.tm_year + 1900,
            (tm.tm_mon + 1) as u32,
            tm.tm_mday as u32,
            tm.tm_hour as u32,
            tm.tm_min as u32,
            tm.tm_sec as u32,
        )
    }
}

#[cfg(all(not(windows), not(target_os = "android")))]
fn local_now_ymdhms() -> (i32, u32, u32, u32, u32, u32) {
    utc_now_ymdhms()
}

/// 兜底：Unix 纪元换算成 UTC 年月日时分秒（无时区库时至少保证日期格式合法）。
#[allow(dead_code)]
fn utc_now_ymdhms() -> (i32, u32, u32, u32, u32, u32) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, mo, d) = civil_from_days(days);
    (
        y as i32,
        mo as u32,
        d as u32,
        (rem / 3600) as u32,
        ((rem % 3600) / 60) as u32,
        (rem % 60) as u32,
    )
}

#[allow(dead_code)]
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 递归复制目录（已存在的同名文件直接覆盖）。
fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("建目录 {} 失败：{e}", to.display()))?;
    let rd = match fs::read_dir(from) {
        Ok(r) => r,
        Err(_) => return Ok(()),
    };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name();
        let target = to.join(name);
        if p.is_dir() {
            copy_tree(&p, &target)?;
        } else if p.is_file() {
            fs::copy(&p, &target).map_err(|e| format!("复制 {} 失败：{e}", p.display()))?;
        }
    }
    Ok(())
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

/// 封面缓存目录：导入时把书里的封面压成 webp 存这儿，书架不再每次开书解压原图。
pub fn covers_dir() -> PathBuf {
    let dir = data_dir().join("covers");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// 用户字体目录：把 .ttf / .otf / .ttc 放进来即可在设置里选用，
/// 选中后只使用这一款字体，不做系统字体回退。
pub fn fonts_dir() -> PathBuf {
    let dir = data_dir().join("fonts");
    let _ = fs::create_dir_all(&dir);
    dir
}

fn settings_path() -> PathBuf {
    data_dir().join("settings.txt")
}

// ---------------- 全书页码缓存（重开 / 重启不必重新逐章排版统计） ----------------

/// 每本书一份：排版签名 + 各章页数。
/// 签名（视口 / 行距 / 段距 / 边距 / 缩进 / 字体）一致才复用，改过排版自动失效重算。
#[derive(Default)]
pub struct PageCache {
    map: HashMap<String, (String, Vec<usize>)>,
}

impl PageCache {
    pub fn load() -> PageCache {
        let mut map: HashMap<String, (String, Vec<usize>)> = HashMap::new();
        let txt = store_read("pages");
        {
            for line in txt.lines() {
                let mut it = line.splitn(3, '|');
                let id = match it.next() {
                    Some(a) if !a.is_empty() => a,
                    _ => continue,
                };
                let sig = it.next().unwrap_or("").to_string();
                let counts: Vec<usize> = it
                    .next()
                    .unwrap_or("")
                    .split(',')
                    .filter_map(|v| v.parse::<usize>().ok())
                    .collect();
                if !counts.is_empty() && counts.iter().all(|&c| c >= 1) {
                    map.insert(id.to_string(), (sig, counts));
                }
            }
        }
        PageCache { map }
    }

    pub fn get(&self, id: &str, sig: &str) -> Option<&[usize]> {
        self.map
            .get(id)
            .filter(|(s, _)| s == sig)
            .map(|(_, c)| c.as_slice())
    }

    pub fn put(&mut self, id: &str, sig: &str, counts: &[usize]) {
        if id.is_empty() || counts.is_empty() {
            return;
        }
        self.map
            .insert(id.to_string(), (sig.to_string(), counts.to_vec()));
        self.save();
    }

    /// 删书 / 重新导入时清掉对应缓存。
    pub fn remove(&mut self, id: &str) {
        if self.map.remove(id).is_some() {
            self.save();
        }
    }

    fn save(&self) {
        let mut out = String::new();
        for (id, (sig, counts)) in &self.map {
            let cs: Vec<String> = counts.iter().map(|c| c.to_string()).collect();
            out.push_str(id);
            out.push('|');
            out.push_str(sig);
            out.push('|');
            out.push_str(&cs.join(","));
            out.push('\n');
        }
        store_write("pages", &out);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bookmark {
    pub chapter: usize,
    pub offset: usize,
    pub label: String,
    /// 添加日期 `yyyy-MM-dd`（书签条目右下角显示）。
    pub date: String,
}

pub struct Bookmarks {
    map: HashMap<String, Vec<Bookmark>>,
}

impl Bookmarks {
    pub fn load() -> Bookmarks {
        let mut map: HashMap<String, Vec<Bookmark>> = HashMap::new();
        let txt = store_read("bookmarks");
        {
            for line in txt.lines() {
                let mut it = line.splitn(5, '|');
                let id = match it.next() {
                    Some(a) if !a.is_empty() => a,
                    _ => continue,
                };
                let ch = it.next().and_then(|v| v.parse::<usize>().ok());
                let off = it.next().and_then(|v| v.parse::<usize>().ok());
                let label = it.next().unwrap_or("").to_string();
                let date = it.next().unwrap_or("").trim().to_string();
                if let (Some(chapter), Some(offset)) = (ch, off) {
                    map.entry(id.to_string()).or_default().push(Bookmark {
                        chapter,
                        offset,
                        label,
                        date,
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
            date: crate::platform::status::date_text(),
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
                    "{id}|{}|{}|{}|{}\n",
                    b.chapter, b.offset, b.label, b.date
                ));
            }
        }
        store_write("bookmarks", &txt);
    }

    /// 删除某本书的全部书签（清除阅读数据 / 自动化测试隔离用）。
    pub fn clear(&mut self, id: &str) {
        if self.map.remove(id).is_some() {
            self.save();
        }
    }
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
    /// 添加日期 `yyyy-MM-dd HH:mm`（笔记条目第一行右侧时间）。
    pub date: String,
    /// 选中原文摘录（本地保存，章节未预载时也能直接显示；ruby 用 \x01长度:注音\x02 标记）。
    pub quote: String,
}

/// 划线笔记按行持久化，一行一条；附注里的换行 / 反斜杠先转义成字面量再写，
/// 读回时还原，笔记内容就能带换行而不破坏文件格式。
fn encode_note(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\r', "\\r")
        .replace('\n', "\\n")
}

fn decode_note(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut esc = false;
    for c in s.chars() {
        if esc {
            match c {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                '\\' => out.push('\\'),
                // 旧数据里没有转义，反斜杠原样保留（如 Windows 路径），
                // 否则读回旧笔记会把路径里的分隔符吃掉。
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else {
            out.push(c);
        }
    }
    if esc {
        out.push('\\');
    }
    out
}

/// 划线笔记：按书保存「显示偏移区间 + 附注」，与书签同一持久化口径。
pub struct Highlights {
    map: HashMap<String, Vec<Highlight>>,
}

impl Highlights {
    pub fn load() -> Highlights {
        let mut map: HashMap<String, Vec<Highlight>> = HashMap::new();
        let txt = store_read("highlights");
        {
            for line in txt.lines() {
                let mut it = line.splitn(9, '|');
                let id = match it.next() {
                    Some(a) if !a.is_empty() => a,
                    _ => continue,
                };
                let ch = it.next().and_then(|v| v.parse::<usize>().ok());
                let s = it.next().and_then(|v| v.parse::<usize>().ok());
                let e = it.next().and_then(|v| v.parse::<usize>().ok());
                // 第五段起为「颜色|样式|附注|日期|原文摘录」；旧格式第五段直接是附注，颜色样式用默认值。
                let fifth = it.next().unwrap_or("");
                let color: Vec<u8> = fifth
                    .split(',')
                    .filter_map(|x| x.trim().parse::<u8>().ok())
                    .collect();
                let (color, style, note, date, quote) = if color.len() == 3 {
                    let style = it.next().and_then(|v| v.parse::<u8>().ok()).unwrap_or(0);
                    let note = decode_note(it.next().unwrap_or(""));
                    let date = it.next().unwrap_or("").trim().to_string();
                    let quote = it.next().unwrap_or("").to_string();
                    ([color[0], color[1], color[2]], style.min(2), note, date, quote)
                } else {
                    // 旧格式附注就是第五段：那时的换行早被替换成空格，这里按原样读。
                    ([0x2B, 0x6C, 0xB0], 0u8, fifth.to_string(), String::new(), String::new())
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
                            date,
                            quote,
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
    /// 与已有划线有任何交集的一律拒绝（返回 false）：重叠的划线删一条会连带删掉
    /// 另一条，点划线时也分不清改的是哪条，所以区间必须互不重叠。
    pub fn add(
        &mut self,
        id: &str,
        chapter: usize,
        start: usize,
        end: usize,
        note: String,
        color: [u8; 3],
        style: u8,
        quote: String,
    ) -> bool {
        let ok = self.insert(
            id,
            Highlight {
                chapter,
                start,
                end,
                note,
                color,
                style,
                date: crate::platform::status::date_text(),
                quote,
            },
        );
        if ok {
            self.save();
        }
        ok
    }

    /// `add` 的本体（不落盘，便于测试）：区间必须与已有划线互不重叠，
    /// 完全相同的区间视为「同一条」，只更新附注与颜色样式。
    fn insert(&mut self, id: &str, h: Highlight) -> bool {
        let Highlight {
            chapter,
            start,
            end,
            note,
            color,
            style,
            date,
            quote,
        } = h;
        if end <= start {
            return false;
        }
        // 附注允许换行（TextEdit 是多行框），只把分隔符换成空格，换行原样保留，
        // 持久化时由 encode_note 转义。CRLF 先归一成 LF，免得存进一个多余的行尾空格。
        let note = note.replace("\r\n", "\n").replace(['|', '\r'], " ");
        let quote = quote.replace('|', " ");
        let exact = self.map.get(id).is_some_and(|v| {
            v.iter()
                .any(|h| h.chapter == chapter && h.start == start && h.end == end)
        });
        if !exact
            && self.map.get(id).is_some_and(|v| {
                v.iter()
                    .any(|h| h.chapter == chapter && h.start < end && start < h.end)
            })
        {
            return false;
        }
        let v = self.map.entry(id.to_string()).or_default();
        if let Some(h) = v
            .iter_mut()
            .find(|h| h.chapter == chapter && h.start == start && h.end == end)
        {
            // 附注一律以本次提交为准，空串也照样写回：用户把内容清空就是不想要
            // 这条附注了（保留旧内容会让「清空后保存」变成「悄悄还原成原文」）。
            h.note = note;
            h.color = color;
            h.style = style;
            if !quote.is_empty() {
                h.quote = quote;
            }
            if h.date.is_empty() {
                h.date = date;
            }
            return true;
        }
        v.push(Highlight {
            chapter,
            start,
            end,
            note,
            color,
            style,
            date,
            quote,
        });
        if v.len() > 500 {
            v.remove(0);
        }
        true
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

    /// 为旧版本未保存原文摘录的笔记补写 quote（一次最多写盘一次）。
    pub fn backfill_quotes(&mut self, id: &str, updates: &[(usize, usize, usize, String)]) -> bool {
        let mut changed = false;
        if let Some(v) = self.map.get_mut(id) {
            for (ch, start, end, quote) in updates {
                if quote.is_empty() {
                    continue;
                }
                if let Some(h) = v.iter_mut().find(|h| h.chapter == *ch && h.start == *start && h.end == *end) {
                    if h.quote.trim().is_empty() {
                        h.quote = quote.clone();
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.save();
        }
        changed
    }

    fn save(&self) {
        let mut txt = String::new();
        for (id, list) in &self.map {
            for h in list {
                txt.push_str(&format!(
                    "{id}|{}|{}|{}|{},{},{}|{}|{}|{}|{}\n",
                    h.chapter,
                    h.start,
                    h.end,
                    h.color[0],
                    h.color[1],
                    h.color[2],
                    h.style,
                    encode_note(&h.note),
                    h.date,
                    h.quote
                ));
            }
        }
        store_write("highlights", &txt);
    }

    /// 删除某本书的全部划线笔记（清除阅读数据 / 自动化测试隔离用）。
    pub fn clear(&mut self, id: &str) {
        if self.map.remove(id).is_some() {
            self.save();
        }
    }
}

impl Settings {
    pub fn load() -> Settings {
        let mut s = Settings::default();
        // 主题表版本：旧版日间表末尾有「深色」，现已并入夜间主题表。
        let mut ver = 1u8;
        let mut loaded = false;
        if let Ok(txt) = fs::read_to_string(settings_path()) {
            loaded = true;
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
                    // 自定义排版方案：`tslot0..2 = used|名字|行距|缩进|段距|左右边距|上下边距`
                    k if k.starts_with("tslot") => {
                        let i = k[5..].parse::<usize>().unwrap_or(usize::MAX);
                        if i < TYPO_SLOTS {
                            let mut it = v.splitn(7, '|');
                            let used = it.next().map(|x| x.trim() == "1").unwrap_or(false);
                            let name = it.next().unwrap_or("").trim().to_string();
                            let mut nums = [0.0f32; 5];
                            for slot in nums.iter_mut() {
                                *slot = it
                                    .next()
                                    .and_then(|x| x.trim().parse::<f32>().ok())
                                    .unwrap_or(0.0);
                            }
                            s.typo_slots[i] = TypoScheme {
                                used,
                                name,
                                spacing: nums[0].clamp(SPACING_MIN, SPACING_MAX),
                                indent: nums[1].clamp(INDENT_MIN, INDENT_MAX),
                                para_gap: nums[2].clamp(PARA_GAP_MIN, PARA_GAP_MAX),
                                pad_x: nums[3].clamp(PAD_X_MIN, PAD_X_MAX),
                                pad_y: nums[4].clamp(PAD_Y_MIN, PAD_Y_MAX),
                            };
                        }
                    }
                    "panel_page" => {
                        if let Ok(x) = v.parse::<u8>() {
                            s.panel_page = x.min(2);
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
                    "custom_nbg" => {
                        let t: Vec<u8> = v
                            .split(',')
                            .filter_map(|x| x.trim().parse::<u8>().ok())
                            .collect();
                        if t.len() >= 3 {
                            s.custom_nbg = [t[0], t[1], t[2]];
                        }
                    }
                    "custom_nfg" => {
                        let t: Vec<u8> = v
                            .split(',')
                            .filter_map(|x| x.trim().parse::<u8>().ok())
                            .collect();
                        if t.len() >= 3 {
                            s.custom_nfg = [t[0], t[1], t[2]];
                        }
                    }
                    "shelf_cols" => {
                        if let Ok(x) = v.parse::<u8>() {
                            s.shelf_cols = x.clamp(SHELF_COLS_MIN, SHELF_COLS_MAX);
                        }
                    }
                    "mem_mode" => {
                        if let Ok(x) = v.parse::<u8>() {
                            s.mem_mode = x.min(crate::budget::MEM_MODE_COUNT - 1);
                        }
                    }
                    "night" => {
                        if let Ok(x) = v.parse::<u8>() {
                            s.night = x.min(crate::render::theme::NIGHT.len() as u8);
                        }
                    }
                    "theme_slot" => {
                        if let Ok(x) = v.parse::<u8>() {
                            s.theme_slot = x.min(THEME_SLOTS as u8 - 1);
                        }
                    }
                    // 自定义主题槽：`cslotD0 / cslotN0 = used|bg|fg`（颜色为 r,g,b）
                    k if k.starts_with("cslotD") || k.starts_with("cslotN") => {
                        let night = k.starts_with("cslotN");
                        let i = k[6..].parse::<usize>().unwrap_or(usize::MAX);
                        if i < THEME_SLOTS {
                            let mut it = v.splitn(3, '|');
                            let used = it.next().map(|x| x.trim() == "1").unwrap_or(false);
                            let parse = |x: Option<&str>| -> Option<[u8; 3]> {
                                let t: Vec<u8> = x?.split(',').filter_map(|v| v.trim().parse::<u8>().ok()).collect();
                                Some([*t.first()?, *t.get(1)?, *t.get(2)?])
                            };
                            if let (Some(bg), Some(fg)) = (parse(it.next()), parse(it.next())) {
                                let slots = if night { &mut s.theme_slots_night } else { &mut s.theme_slots_day };
                                if slots.len() < THEME_SLOTS {
                                    slots.resize(THEME_SLOTS, ThemeSlot::default());
                                }
                                slots[i] = ThemeSlot { used, bg, fg };
                            }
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
                            s.bright = x.clamp(BRIGHT_MIN, BRIGHT_MAX);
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
                    "borderless" => s.borderless = v == "1" || v == "true",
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
                s.night = 0;
                s.theme = 0;
            }
        }
        s.theme = s.theme.min(day_len);
        s.night = s.night.min(crate::render::theme::NIGHT.len() as u8);
        if s.theme_slots_day.len() < THEME_SLOTS {
            s.theme_slots_day.resize(THEME_SLOTS, ThemeSlot::default());
        }
        if s.theme_slots_night.len() < THEME_SLOTS {
            s.theme_slots_night.resize(THEME_SLOTS, ThemeSlot::default());
        }
        if ver < 7 {
            // 边距重标（v6 → v7）：v6 的上下边距是「从行盒顶算起」的，行顶上方
            // 还有半个行距的空隙，页顶实际比左右宽出一档（看着就是上下不平均）。
            // v7 改成与左右同一口径（墨迹到页边的距离），预设档位也随之等宽。
            // 旧值无法判断用户当初的意图，直接回到默认档位。
            let d = Settings::default();
            s.pad_x = d.pad_x;
            s.pad_y = d.pad_y;
        }
        if ver < 8 {
            // 主题表重排（v7 → v8）：色卡把「浅色」「深色」各自排到本类最前，
            // 旧下标按新表顺序换算，用户上次选的主题保持不变。
            const DAY_MAP: [u8; 8] = [5, 1, 6, 7, 2, 3, 4, 0];
            const NIGHT_MAP: [u8; 10] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 0];
            if (s.theme as usize) < DAY_MAP.len() {
                s.theme = DAY_MAP[s.theme as usize];
            }
            if (s.night as usize) < NIGHT_MAP.len() {
                // 旧夜间表 10 套按 2026-12 新表（7 套）折算：前 7 套按位对应，其余归到「深灰」。
                let m = NIGHT_MAP[s.night as usize];
                s.night = if (m as usize) < crate::render::theme::NIGHT.len() { m } else { 0 };
            }
        }
        if ver < 10 && loaded && s.night_mode && s.night as usize >= crate::render::theme::NIGHT.len() {
            // v9 → v10：夜间「自定义」以前和日间共用 custom_bg/custom_fg，迁到独立的夜间字段。
            s.custom_nbg = s.custom_bg;
            s.custom_nfg = s.custom_fg;
        }
        s.shelf_cols = s.shelf_cols.clamp(SHELF_COLS_MIN, SHELF_COLS_MAX);
        s.mem_mode = s.mem_mode.min(crate::budget::MEM_MODE_COUNT - 1);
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
        // 自定义排版方案逐槽落盘；名字里的分隔符与换行换成空格，读回来才不会被截断。
        let mut slots = String::new();
        for i in 0..TYPO_SLOTS {
            let s = match self.typo_slots.get(i) {
                Some(s) => s,
                None => continue,
            };
            slots.push_str(&format!(
                "tslot{i}={}|{}|{}|{}|{}|{}|{}\n",
                if s.used { 1 } else { 0 },
                s.name.replace(['|', '\n', '\r'], " "),
                s.spacing,
                s.indent,
                s.para_gap,
                s.pad_x,
                s.pad_y
            ));
        }
        // 自定义主题槽逐个落盘（日间 cslotD / 夜间 cslotN）。
        let mut cslots = String::new();
        for (night, slots) in [(false, &self.theme_slots_day), (true, &self.theme_slots_night)] {
            for i in 0..THEME_SLOTS {
                let s = match slots.get(i) {
                    Some(s) => s,
                    None => continue,
                };
                cslots.push_str(&format!(
                    "cslot{}{}={}|{},{},{}|{},{},{}\n",
                    if night { "N" } else { "D" },
                    i,
                    if s.used { 1 } else { 0 },
                    s.bg[0],
                    s.bg[1],
                    s.bg[2],
                    s.fg[0],
                    s.fg[1],
                    s.fg[2]
                ));
            }
        }
        let txt = format!(
            "ver=11\nsize={}\nspacing={}\nindent={}\npara_gap={}\nctypo={},{},{},{},{}\ntypo_custom={}\npad_x={}\npad_y={}\n{}panel_page={}\ntheme={}\nnight={}\nnight_mode={}\ncustom_bg={},{},{}\ncustom_fg={},{},{}\ncustom_nbg={},{},{}\ncustom_nfg={},{},{}\nshelf_cols={}\nmem_mode={}\n{}theme_slot={}\ntop={}\nswipe_back={}\nzone={}\nui_scale={}\nhl_color={},{},{}\nhl_style={}\nbright={}\nsys_bright={}\nanim={}\nwin={}\nborderless={}\nfont={}\ntoc_w={}\ntoc_collapsed={}\n",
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
            slots,
            self.panel_page.min(2),
            self.theme,
            self.night,
            if self.night_mode { 1 } else { 0 },
            self.custom_bg[0],
            self.custom_bg[1],
            self.custom_bg[2],
            self.custom_fg[0],
            self.custom_fg[1],
            self.custom_fg[2],
            self.custom_nbg[0],
            self.custom_nbg[1],
            self.custom_nbg[2],
            self.custom_nfg[0],
            self.custom_nfg[1],
            self.custom_nfg[2],
            self.shelf_cols.clamp(SHELF_COLS_MIN, SHELF_COLS_MAX),
            self.mem_mode.min(crate::budget::MEM_MODE_COUNT - 1),
            cslots,
            self.theme_slot,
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
            if self.borderless { 1 } else { 0 },
            self.font,
            self.toc_w,
            collapsed.join("||")
        );
        let _ = fs::write(settings_path(), txt);
    }
}

pub struct Progress {
    map: HashMap<String, (usize, usize, f32)>,
    dirty: bool,
}

impl Progress {
    pub fn load() -> Progress {
        let mut map = HashMap::new();
        let txt = store_read("progress");
        {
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
        Progress { map, dirty: false }
    }

    pub fn get(&self, id: &str) -> Option<(usize, usize)> {
        self.map.get(id).map(|v| (v.0, v.1))
    }

    pub fn percent(&self, id: &str) -> Option<f32> {
        self.map.get(id).map(|v| v.2)
    }

    /// 只更新内存并标脏；落盘由 App 的延迟写盘流程合并执行（返回书架 / 退出时不再同步写盘卡一下）。
    pub fn set(&mut self, id: &str, chapter: usize, offset: usize, percent: f32) {
        self.map
            .insert(id.to_string(), (chapter, offset, percent.clamp(0.0, 1.0)));
        self.dirty = true;
    }

    pub fn flush(&mut self) {
        if self.dirty {
            self.dirty = false;
            self.save();
        }
    }

    fn save(&self) {
        let mut txt = String::new();
        for (id, (ch, off, pct)) in &self.map {
            txt.push_str(&format!("{id}|{ch}|{off}|{pct:.4}\n"));
        }
        store_write("progress", &txt);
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

#[cfg(test)]
mod tests {
    use super::{decode_note, encode_note, Highlight, Highlights};
    use std::collections::HashMap;

    #[test]
    fn backup_stamp_is_fixed_width_local_time() {
        let s = super::local_stamp();
        let b = s.as_bytes();
        assert_eq!(b.len(), 19, "格式应为 YYYY-MM-DD HH-MM-SS: {s}");
        assert_eq!(&s[4..5], "-");
        assert_eq!(&s[7..8], "-");
        assert_eq!(&s[10..11], " ");
        assert_eq!(&s[13..14], "-");
        assert_eq!(&s[16..17], "-");
        for i in [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18] {
            assert!(b[i].is_ascii_digit(), "非数字位: {s}");
        }
        // 同格式按字符串倒序即按时间倒序。
        assert!("2026-12-25 20-34-28" > "2026-12-25 20-34-27");
        assert_eq!(super::civil_from_days(0), (1970, 1, 1));
    }

    #[test]
    fn note_escapes_roundtrip() {
        // 换行、回车、反斜杠都要原样还原，且编码后不含真正的换行（不破坏按行存储）。
        for s in [
            "第一行\n第二行",
            "a\r\nb",
            "路径 C:\\books\\x.epub",
            "结尾反斜杠 \\",
            "普通附注",
            "",
        ] {
            let enc = encode_note(s);
            assert!(!enc.contains('\n') && !enc.contains('\r'), "编码后不该有换行: {enc}");
            assert_eq!(decode_note(&enc), s);
        }
    }

    #[test]
    fn highlight_rejects_overlap_and_keeps_single_line() {
        // 划线与已有区间有交集就必须拒绝：重叠的两条删一条会连带删掉另一条。
        let mut hl = Highlights {
            map: HashMap::new(),
        };
        let h = |chapter, start, end, note: &str| Highlight {
            chapter,
            start,
            end,
            note: note.to_string(),
            color: [0x2B, 0x6C, 0xB0],
            style: 0,
            date: String::new(),
            quote: String::new(),
        };
        assert!(hl.insert("book", h(0, 10, 20, "甲")));
        assert!(!hl.insert("book", h(0, 15, 25, "乙")), "部分重叠要拒绝");
        assert!(!hl.insert("book", h(0, 5, 30, "乙")), "完全包住要拒绝");
        assert!(!hl.insert("book", h(0, 8, 12, "乙")), "只压住开头要拒绝");
        assert!(hl.insert("book", h(0, 20, 30, "乙")), "首尾相接不算重叠");
        assert!(hl.insert("book", h(1, 10, 20, "丙")), "不同章节互不影响");
        // 同一区间再写一次只是改附注，不新增也不删除。
        assert!(hl.insert("book", h(0, 10, 20, "甲改")));
        assert_eq!(hl.list("book").len(), 3);
        assert_eq!(hl.list("book")[0].note, "甲改");
        // 附注一律以本次提交为准：清空也照原样写回空串（不再「悄悄还原」原文）。
        assert!(hl.insert("book", h(0, 10, 20, "")));
        assert_eq!(hl.list("book")[0].note, "");
    }
}