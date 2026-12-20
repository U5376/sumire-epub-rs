//! 主题表：照抄 iReader 6.8 脱壳资源里的 `theme_*.xml`（SPEC §8.10）。
//!
//! 原版把主题分成两套独立体系：
//! * 日间主题（`theme_bg1..5`、`theme_bg_huyan`、`theme_pager`、`theme_bgfine`），
//!   可以带背景图（`DayUseBgImg` / `DayBgImgPath`），由用户自己选；
//! * 夜间主题（`theme_bg_yejian*`），纯色、无背景图，与日间主题互不影响。
//!
//! 颜色取值是原版 XML 里的 Android ARGB 负整数，这里换成 RGB 字面量。

/// 主题背景图：原版 `DayBgImgPath` 指向的资源，随二进制一起打包。
#[derive(Clone, Copy, Debug)]
pub struct BgImg {
    pub bytes: &'static [u8],
    /// 小尺寸纹理按原版的做法平铺；整页大图（羊皮纸）拉伸铺满。
    pub tile: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub name: &'static str,
    /// 是否为深色系（界面控件用 egui 的 dark / light 视觉风格）。
    pub dark: bool,
    /// 是否夜间主题（对应原版 `NightMode` 开关，划线亮度适配要按它分支）。
    pub night: bool,
    pub bg: [u8; 3],
    pub fg: [u8; 3],
    pub rt_fg: [u8; 3],
    pub sel: [u8; 4],
    pub emph: [u8; 3],
    pub rule: [u8; 3],
    /// 正文底图（日间主题专属，夜间主题一律为 None）。
    pub bg_img: Option<BgImg>,
}

const fn mix(a: [u8; 3], b: [u8; 3], num: u32, den: u32) -> [u8; 3] {
    [
        ((a[0] as u32 * num + b[0] as u32 * (den - num)) / den) as u8,
        ((a[1] as u32 * num + b[1] as u32 * (den - num)) / den) as u8,
        ((a[2] as u32 * num + b[2] as u32 * (den - num)) / den) as u8,
    ]
}

/// 日间主题：底色 / 字色 / 是否深色 / 背景图。
const fn day(
    name: &'static str,
    dark: bool,
    bg: [u8; 3],
    fg: [u8; 3],
    bg_img: Option<BgImg>,
) -> Theme {
    Theme {
        name,
        dark,
        night: false,
        bg,
        fg,
        // 注音 / 页眉页脚小字：只比正文略淡一档（压向底色 1/5），
        // 压得太狠在浅色主题上会变成浅灰、在深色主题上会糊进底色。
        rt_fg: mix(fg, bg, 4, 5),
        sel: if dark {
            [0x4F, 0xA8, 0xE8, 0x50]
        } else {
            [0x00, 0x78, 0xD4, 0x40]
        },
        emph: fg,
        rule: mix(fg, bg, 1, 5),
        bg_img,
    }
}

/// 夜间主题：纯色，无背景图。
const fn mk_night(name: &'static str, bg: [u8; 3], fg: [u8; 3]) -> Theme {
    Theme {
        name,
        dark: true,
        night: true,
        bg,
        fg,
        rt_fg: mix(fg, bg, 4, 5),
        sel: [0x4F, 0xA8, 0xE8, 0x50],
        emph: fg,
        rule: mix(fg, bg, 1, 5),
        bg_img: None,
    }
}

const BG1: BgImg = BgImg {
    bytes: include_bytes!("theme_assets/bg1.png"),
    tile: true,
};
const BG3: BgImg = BgImg {
    bytes: include_bytes!("theme_assets/bg3.png"),
    tile: true,
};
const BG5: BgImg = BgImg {
    bytes: include_bytes!("theme_assets/bg5.png"),
    tile: true,
};
const BGFINE: BgImg = BgImg {
    bytes: include_bytes!("theme_assets/bgfine.png"),
    tile: true,
};
const PAPER: BgImg = BgImg {
    bytes: include_bytes!("theme_assets/paper.jpg"),
    tile: false,
};

/// 日间主题（`theme_bg*.xml` 原样取值）。
/// 色卡顺序按「最常用在前」排：浅色（纯白底）打头，其余底图 / 护眼系依次往后。
/// 深色系主题一律归到夜间主题表（见 `NIGHT` 开头的「深色」）。
pub static DAY: [Theme; 8] = [
    // 浅色（SPEC §8.10 原值）：纯白底 + 近黑字，最干净的阅读底色
    day("浅色", false, [0xFF, 0xFF, 0xFF], [0x22, 0x22, 0x22], None),
    // 空灵：DayBgColor #F5F4F0 / DayFontColor #3D3D3D（原版 DayUseBgImg=false）
    day("空灵", false, [0xF5, 0xF4, 0xF0], [0x3D, 0x3D, 0x3D], None),
    // 护眼：DayBgColor #CCE8CF / DayFontColor #333333
    day("护眼", false, [0xCC, 0xE8, 0xCF], [0x33, 0x33, 0x33], None),
    // 羊皮纸：DayBgColor #D2C5A2 / DayFontColor #3A342B / paper.jpg
    day("羊皮纸", false, [0xD2, 0xC5, 0xA2], [0x3A, 0x34, 0x2B], Some(PAPER)),
    // 精细：DayFontColor #38393A / bgfine.png（原版没写 DayBgColor，取底图均值）
    day("精细", false, [0xF5, 0xF4, 0xEC], [0x38, 0x39, 0x3A], Some(BGFINE)),
    // 苍劲：DayBgColor #393430 / DayFontColor #95938F / bg1.png
    day("苍劲", true, [0x39, 0x34, 0x30], [0x95, 0x93, 0x8F], Some(BG1)),
    // 海蓝：DayBgColor #001D29 / DayFontColor #637079 / bg3.png
    day("海蓝", true, [0x00, 0x1D, 0x29], [0x63, 0x70, 0x79], Some(BG3)),
    // 书香：DayBgColor #000000 / DayFontColor #3A342B / bg5.png（底色被底图盖住）
    day("书香", false, [0x00, 0x00, 0x00], [0x3A, 0x34, 0x2B], Some(BG5)),
];

/// 夜间主题（`theme_bg_yejian*.xml` 原样取值），与日间主题完全独立。
/// 同样按「最常用在前」排：深色（纯灰底 + 浅字）打头，纯黑系夜间主题依次往后。
pub static NIGHT: [Theme; 10] = [
    // 深色（SPEC §8.10 原值）：纯色夜间，不带底图
    mk_night("深色", [0x1E, 0x1E, 0x1E], [0xD4, 0xD4, 0xD4]),
    // theme_bg_yejian4.xml：夜间（默认）
    mk_night("夜间", [0x00, 0x00, 0x00], [0x33, 0x33, 0x33]),
    // theme_bg_yejian1.xml
    mk_night("夜间1", [0x15, 0x1C, 0x1F], [0x4D, 0x50, 0x52]),
    // theme_bg_yejian2.xml
    mk_night("夜间2", [0x00, 0x00, 0x00], [0x37, 0x37, 0x37]),
    // theme_bg_yejian3.xml
    mk_night("夜间3", [0x00, 0x00, 0x00], [0x5F, 0x5F, 0x5F]),
    // theme_bg_yejian.xml
    mk_night("夜间4", [0x15, 0x2B, 0x06], [0x60, 0x70, 0x57]),
    // theme_bg_yejian5.xml
    mk_night("夜间5", [0x00, 0x00, 0x00], [0x49, 0x49, 0x49]),
    // theme_bg_yejian6.xml（省电）
    mk_night("省电", [0x00, 0x00, 0x00], [0x22, 0x22, 0x22]),
    // theme_bg_yejian8.xml
    mk_night("夜间8", [0x17, 0x1F, 0x27], [0x44, 0x50, 0x53]),
    // theme_bg_yejian9.xml
    mk_night("夜间9", [0x25, 0x1C, 0x05], [0x57, 0x4F, 0x3C]),
];

/// 书架固定配色：书架不跟随阅读主题，始终保持原来的浅色外观。
pub const SHELF: Theme = day("书架", false, [0xF5, 0xF4, 0xF0], [0x3D, 0x3D, 0x3D], None);

pub fn get(idx: u8) -> Theme {
    DAY[(idx as usize).min(DAY.len() - 1)]
}

pub fn night(idx: u8) -> Theme {
    NIGHT[(idx as usize).min(NIGHT.len() - 1)]
}

/// 日间主题的「自定义」配色：底色与字色由用户自己选（夜间主题不可自定义）。
pub fn custom(bg: [u8; 3], fg: [u8; 3]) -> Theme {
    // 底色偏暗就按深色系处理，界面控件的描边/强调色跟着变。
    let lum = 0.299 * bg[0] as f32 + 0.587 * bg[1] as f32 + 0.114 * bg[2] as f32;
    day("自定义", lum < 128.0, bg, fg, None)
}