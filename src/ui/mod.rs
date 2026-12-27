//! 内置 CPU UI 层：直接画到 CPU 帧缓冲的即时模式界面层（非第三方库）。
//!
//! 去掉 egui 之后，界面不再生成三角形网格再光栅化，而是每帧把控件直接画进
//! [`CpuSurface`]：矩形 / 圆角 / SDF 图标 / 缓存字形覆盖率位图 / 图片 blit。
//! 命中测试采用「先登记、帧末结算」：
//! - 画控件时调用 [`Ui::hit`] 登记 `(id, rect)`，同时读取上一帧结算出的
//!   `active / click` 状态（`Response`）；
//! - 帧末 [`Ui::finish`] 按登记顺序（后画的在上层）挑出落点最靠上的控件，
//!   决定下一次按压归谁，并在抬指帧结算 click。
//!
//! 输入坐标在 [`Input`] 里统一存物理像素，[`Ui`] 里按 `scale = density * ui_scale`
//! 换算成 UI 点；阅读排版坐标用 `density` 换算（正文大小不随界面缩放变化）。

pub mod paint;
pub mod pic;
pub use pic::Pic;

use crate::platform::cpu::CpuSurface;
use crate::render::glyph;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Pos {
    pub x: f32,
    pub y: f32,
}

pub const fn pos(x: f32, y: f32) -> Pos {
    Pos { x, y }
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    pub fn from_ltrb(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0.0),
            h: (y1 - y0).max(0.0),
        }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn cx(&self) -> f32 {
        self.x + self.w * 0.5
    }

    pub fn cy(&self) -> f32 {
        self.y + self.h * 0.5
    }

    pub fn center(&self) -> Pos {
        pos(self.cx(), self.cy())
    }

    pub fn contains(&self, p: Pos) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    pub fn inset(&self, d: f32) -> Rect {
        self.shrink2(d, d)
    }

    pub fn shrink2(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(
            self.x + dx,
            self.y + dy,
            (self.w - 2.0 * dx).max(0.0),
            (self.h - 2.0 * dy).max(0.0),
        )
    }

    pub fn offset(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }

    pub fn intersect(&self, o: &Rect) -> Option<Rect> {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = self.right().min(o.right());
        let y1 = self.bottom().min(o.bottom());
        if x1 <= x0 || y1 <= y0 {
            None
        } else {
            Some(Rect::new(x0, y0, x1 - x0, y1 - y0))
        }
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }
}

/// 0xAARRGGBB 直通颜色。绘制时再按需要换算成预乘像素。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Color(pub u32);

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color(((0xFFu32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32)
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
        Color(((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32)
    }

    pub const fn rgb8(c: [u8; 3]) -> Color {
        Color::rgb(c[0], c[1], c[2])
    }

    pub const fn white() -> Color {
        Color(0xFFFF_FFFF)
    }

    pub const fn black() -> Color {
        Color(0xFF00_0000)
    }

    pub const fn transparent() -> Color {
        Color(0)
    }

    #[inline]
    pub fn a(self) -> u8 {
        (self.0 >> 24) as u8
    }
    #[inline]
    pub fn r(self) -> u8 {
        (self.0 >> 16) as u8
    }
    #[inline]
    pub fn g(self) -> u8 {
        (self.0 >> 8) as u8
    }
    #[inline]
    pub fn b(self) -> u8 {
        self.0 as u8
    }

    /// 按 k (0..1) 乘透明度。
    pub fn fade(self, k: f32) -> Color {
        let a = (self.a() as f32 * k.clamp(0.0, 1.0)).round().clamp(0.0, 255.0) as u8;
        Color((self.0 & 0x00FF_FFFF) | ((a as u32) << 24))
    }

    pub fn with_alpha(self, a: u8) -> Color {
        Color((self.0 & 0x00FF_FFFF) | ((a as u32) << 24))
    }

    /// 线性插值（直通空间，界面配色足够）。
    pub fn mix(self, other: Color, t: f32) -> Color {
        let t = t.clamp(0.0, 1.0);
        let f = |a: u8, b: u8| -> u8 { (a as f32 + (b as f32 - a as f32) * t).round() as u8 };
        Color::rgba(
            f(self.r(), other.r()),
            f(self.g(), other.g()),
            f(self.b(), other.b()),
            f(self.a(), other.a()),
        )
    }

    /// 预乘 RGBA 像素。
    pub fn premul(self) -> [u8; 4] {
        let a = self.a() as u32;
        [
            (self.r() as u32 * a / 255) as u8,
            (self.g() as u32 * a / 255) as u8,
            (self.b() as u32 * a / 255) as u8,
            self.a(),
        ]
    }
}

/// 帧内输入的按键（字符输入走 `Input::text`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Escape,
    Back,
    Enter,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Tab,
    Home,
    End,
    F11,
    Copy,
    Cut,
    Paste,
    SelectAll,
}

/// 键盘事件里跨帧保留的修饰键状态。
#[derive(Clone, Copy, Default, Debug)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

/// 持久输入状态（App 持有，跨帧）。
pub struct Input {
    pub time: f64,
    /// 指针位置（物理像素）。
    pub pos: (f32, f32),
    pub down: bool,
    press_px: (f32, f32),
    pub press_time: f64,
    down_pending: bool,
    up_pending: bool,
    cancel_pending: bool,
    up_px: (f32, f32),
    scroll_pending: f32,
    /// 当前帧待处理的按键 / 文本 / 返回键（帧末清空）。
    pub keys: Vec<Key>,
    pub text: String,
    /// IME 组合中的临时文本（拼音/候选），由 `Ime::Preedit` 更新、提交/结束时清空。
    pub preedit: String,
    pub back: bool,
    pub mods: Mods,

    // ---- 每帧结算结果（UI 点）----
    pub ptr: Pos,
    pub press_started: bool,
    pub released: bool,
    /// 本次按压起点（UI 点）。
    pub press_pos: Pos,
    pub press_time_ui: f64,
    /// 相对上一帧的位移（UI 点），用于拖动跟手。
    pub move_delta: (f32, f32),
    pub scroll: f32,
    /// 本帧右键按下位置（UI 点，帧末清空）。
    pub right_click: Option<Pos>,
    right_pending: Option<(f32, f32)>,
    pub dt: f32,
    /// 当前占据按压的控件 id（0 表示背景 / 画布）。
    pub active: Option<u64>,
    pub active_rect: Rect,
    pub active_moved: bool,
    pub click: Option<u64>,
    /// 连续点击计数（1 单击 / 2 双击 / 3 三击），抬指当帧有效。
    pub tap_count: u8,
    pub tap_pos: Pos,
    pub last_down_time: f64,

    // 内部
    last_frame_time: f64,
    last_pos: (f32, f32),
    last_up_t: f64,
    last_up_px: (f32, f32),
    taps: u8,
    last_hits: Vec<(u64, Rect)>,
    pending_tap_click: Option<(f32, f32)>,
    down_moved_px: f32,
}

impl Default for Input {
    fn default() -> Self {
        Input {
            time: 0.0,
            pos: (0.0, 0.0),
            down: false,
            press_px: (0.0, 0.0),
            press_time: 0.0,
            down_pending: false,
            up_pending: false,
            cancel_pending: false,
            up_px: (0.0, 0.0),
            scroll_pending: 0.0,
            keys: Vec::new(),
            text: String::new(),
            preedit: String::new(),
            back: false,
            mods: Mods::default(),
            ptr: Pos::default(),
            press_started: false,
            released: false,
            press_pos: Pos::default(),
            press_time_ui: 0.0,
            move_delta: (0.0, 0.0),
            scroll: 0.0,
            dt: 0.0,
            right_click: None,
            right_pending: None,
            active: None,
            active_rect: Rect::default(),
            active_moved: false,
            click: None,
            tap_count: 0,
            tap_pos: Pos::default(),
            last_down_time: 0.0,
            last_frame_time: 0.0,
            last_pos: (0.0, 0.0),
            last_up_t: -10.0,
            last_up_px: (0.0, 0.0),
            taps: 0,
            last_hits: Vec::new(),
            pending_tap_click: None,
            down_moved_px: 0.0,
        }
    }
}

impl Input {
    pub fn move_to(&mut self, x: f32, y: f32) {
        self.pos = (x, y);
    }

    pub fn press(&mut self, x: f32, y: f32, t: f64) {
        if self.down {
            return;
        }
        self.time = t;
        self.pos = (x, y);
        self.down = true;
        self.press_px = (x, y);
        self.press_time = t;
        self.down_pending = true;
        self.up_pending = false;
        self.cancel_pending = false;
        self.down_moved_px = 0.0;
    }

    pub fn release(&mut self, x: f32, y: f32, t: f64) {
        if !self.down {
            return;
        }
        self.time = t;
        self.pos = (x, y);
        self.down = false;
        self.up_px = (x, y);
        self.up_pending = true;
        // 连续点击：短时间内、位置相近的抬指累计 1→2→3。
        let dist = ((x - self.last_up_px.0).powi(2) + (y - self.last_up_px.1).powi(2)).sqrt();
        let moved =
            ((x - self.press_px.0).powi(2) + (y - self.press_px.1).powi(2)).sqrt();
        if t - self.last_up_t <= 0.34 && dist <= 64.0 && moved <= 40.0 {
            self.taps = (self.taps + 1).min(3);
        } else {
            self.taps = 1;
        }
        self.last_up_t = t;
        self.last_up_px = (x, y);
    }

    /// 触摸被系统取消 / 多指切换：按抬起处理但不算点击。
    pub fn cancel(&mut self, t: f64) {
        self.time = t;
        self.down = false;
        self.cancel_pending = true;
        self.up_px = self.pos;
        self.up_pending = true;
        self.taps = 0;
    }

    pub fn scroll(&mut self, dy_px: f32) {
        self.scroll_pending += dy_px;
    }

    /// 记录一次右键按下（下一帧折算成 UI 坐标供控件处理，不参与左键点击/拖动）。
    pub fn right_press(&mut self, x: f32, y: f32) {
        self.right_pending = Some((x, y));
    }

    pub fn push_key(&mut self, k: Key) {
        self.keys.push(k);
    }

    pub fn push_text(&mut self, s: &str) {
        self.text.push_str(s);
    }

    /// 帧开始：把事件队列里的变化落到本帧的结算状态。
    pub fn begin_frame(&mut self, scale: f32, w: f32, h: f32) {
        let s = scale.max(0.1);
        let now = self.time;
        self.dt = if self.last_frame_time > 0.0 {
            (now - self.last_frame_time).clamp(0.0, 0.1) as f32
        } else {
            0.016
        };
        self.last_pos = if self.last_frame_time > 0.0 { self.last_pos } else { self.pos };
        self.last_frame_time = now;

        let dx = (self.pos.0 - self.last_pos.0) / s;
        let dy = (self.pos.1 - self.last_pos.1) / s;
        self.move_delta = (dx, dy);
        self.last_pos = self.pos;
        self.ptr = Pos { x: self.pos.0 / s, y: self.pos.1 / s };

        // 拖动超阈：按按下点算总位移。
        if self.down {
            let ddx = self.pos.0 - self.press_px.0;
            let ddy = self.pos.1 - self.press_px.1;
            self.down_moved_px = (ddx * ddx + ddy * ddy).sqrt();
            if self.down_moved_px > 8.0 * s {
                self.active_moved = true;
            }
        }

        self.press_started = self.down_pending;
        self.down_pending = false;
        if self.press_started {
            self.press_pos = Pos { x: self.press_px.0 / s, y: self.press_px.1 / s };
            self.press_time_ui = self.press_time;
            self.last_down_time = now;
            self.active = None;
            self.active_moved = false;
        }

        self.released = self.up_pending;
        self.up_pending = false;
        self.click = None;
        self.tap_count = 0;
        if self.released {
            self.tap_count = self.taps;
            self.tap_pos = Pos { x: self.up_px.0 / s, y: self.up_px.1 / s };
            if self.cancel_pending {
                self.cancel_pending = false;
                self.active = None;
            } else if let Some((px, py)) = self.pending_tap_click.take() {
                // 同一帧内完成的轻点：直接拿上一帧登记的控件表找最上层。
                let p = Pos { x: px / s, y: py / s };
                self.click = Some(self.topmost_at(p));
            } else if let Some(id) = self.active.take() {
                // 没有拖动、抬指位置在按压控件内 → 点击。
                let p = Pos { x: self.up_px.0 / s, y: self.up_px.1 / s };
                let near = (self.up_px.0 - self.press_px.0).powi(2)
                    + (self.up_px.1 - self.press_px.1).powi(2)
                    <= (24.0 * s) * (24.0 * s);
                let was_moved = self.active_moved || self.down_moved_px > 8.0 * s;
                let inside = self.active_rect.inset(-10.0).contains(p) || id == 0;
                if !was_moved && near && inside && id != 0 {
                    self.click = Some(id);
                }
            }
            self.active = None;
            self.active_moved = false;
        }
        if self.down && self.press_started {
            self.active_moved = false;
        }

        // 同一帧里的按下 + 抬起（高速点击 / 脚本注入）：留到帧末结算。
        if self.press_started && self.released && self.click.is_none() && self.tap_count > 0 {
            self.pending_tap_click = Some(self.press_px);
            self.released = false;
        }

        self.scroll = self.scroll_pending / s;
        self.scroll_pending = 0.0;
        self.right_click = self.right_pending.take().map(|(px, py)| Pos { x: px / s, y: py / s });

        let _ = (w, h);
    }

    fn topmost_at(&self, p: Pos) -> u64 {
        for (id, r) in self.last_hits.iter().rev() {
            if *id != 0 && r.contains(p) {
                return *id;
            }
        }
        0
    }

    pub fn end_frame(&mut self, hits: &[(u64, Rect)], scale: f32) {
        let s = scale.max(0.1);
        self.right_click = None;
        self.last_hits.clear();
        self.last_hits.extend_from_slice(hits);
        // 按下帧：在帧末按后画的在上层结算按压归属。
        if self.press_started && self.active.is_none() && self.down {
            let p = self.press_pos;
            let mut hit: Option<(u64, Rect)> = None;
            for (id, r) in hits.iter().rev() {
                if *id != 0 && r.contains(p) {
                    hit = Some((*id, *r));
                    break;
                }
            }
            match hit {
                Some((id, r)) => {
                    self.active = Some(id);
                    self.active_rect = r;
                }
                None => {
                    self.active = Some(0);
                    self.active_rect = Rect::new(0.0, 0.0, 100000.0, 100000.0);
                }
            }
            self.active_moved = false;
        }
        // 同帧点击：在帧末用新登记的控件表找最上层。
        if let Some((px, py)) = self.pending_tap_click.take() {
            if !self.down {
                let p = Pos { x: px / s, y: py / s };
                self.click = Some(self.topmost_at(p));
            }
        }
        // 帧末清理一次性事件。
        self.keys.clear();
        self.text.clear();
        self.back = false;
    }
}

/// 控件交互结果。
#[derive(Clone, Copy, Debug, Default)]
pub struct Response {
    pub id: u64,
    pub hover: bool,
    pub down: bool,
    pub clicked: bool,
    pub dragging: bool,
    pub drag_dx: f32,
    pub drag_dy: f32,
}

/// 单行 / 多行文本编辑状态。
#[derive(Clone, Debug, Default)]
pub struct Edit {
    pub buf: String,
    /// 光标：字节下标（始终落在字符边界）。
    pub cursor: usize,
    /// 选区 `[start, end)`（字节下标，字符边界）；`None` 表示无选区。
    pub sel: Option<(usize, usize)>,
    /// 当前正在拖动哪一端选区柄：`None` 无拖动，`Some(false)` 拖起点，`Some(true)` 拖终点。
    pub sel_drag: Option<bool>,
}

impl Edit {
    pub fn new(s: &str) -> Edit {
        Edit { buf: s.to_string(), cursor: s.len(), sel: None, sel_drag: None }
    }

    pub fn set(&mut self, s: &str) {
        self.buf = s.to_string();
        self.cursor = self.buf.len();
        self.sel = None;
        self.sel_drag = None;
    }

    pub fn select_all(&mut self) {
        if !self.buf.is_empty() {
            self.sel = Some((0, self.buf.len()));
            self.cursor = self.buf.len();
        }
    }

    pub fn selected_text(&self) -> Option<String> {
        self.sel.map(|(a, b)| self.buf[a.min(self.buf.len())..b.min(self.buf.len())].to_string())
    }

    fn delete_sel(&mut self) -> bool {
        if let Some((a, b)) = self.sel.take() {
            let (a, b) = (a.min(self.buf.len()), b.min(self.buf.len()));
            if a < b {
                self.buf.replace_range(a..b, "");
                self.cursor = a;
                return true;
            }
        }
        false
    }

    /// 处理本帧按键与文本输入。`multiline` 为真时回车换行，否则忽略回车。
    pub fn handle(&mut self, keys: &[Key], text: &str, multiline: bool) -> bool {
        let before = (self.buf.len(), self.cursor);
        // 有选区时，输入 / 退格 / 删除先替换或删掉选区内容。
        let is_edit = !text.is_empty()
            || keys.iter().any(|k| matches!(k, Key::Backspace | Key::Delete));
        if is_edit && self.sel.is_some() {
            self.delete_sel();
        }
        for &k in keys {
            match k {
                Key::Backspace => {
                    if self.cursor > 0 {
                        let prev = self.buf[..self.cursor]
                            .char_indices()
                            .next_back()
                            .map(|(i, _)| i)
                            .unwrap_or(0);
                        self.buf.replace_range(prev..self.cursor, "");
                        self.cursor = prev;
                    }
                }
                Key::Delete => {
                    if self.cursor < self.buf.len() {
                        let next = self.buf[self.cursor..]
                            .char_indices()
                            .nth(1)
                            .map(|(i, _)| self.cursor + i)
                            .unwrap_or(self.buf.len());
                        self.buf.replace_range(self.cursor..next, "");
                    }
                }
                Key::Left => {
                    self.sel = None;
                    if self.cursor > 0 {
                        self.cursor = self.buf[..self.cursor]
                            .char_indices()
                            .next_back()
                            .map(|(i, _)| i)
                            .unwrap_or(0);
                    }
                }
                Key::Right => {
                    self.sel = None;
                    if self.cursor < self.buf.len() {
                        self.cursor = self.buf[self.cursor..]
                            .char_indices()
                            .nth(1)
                            .map(|(i, _)| self.cursor + i)
                            .unwrap_or(self.buf.len());
                    }
                }
                Key::Home => { self.sel = None; self.cursor = 0; }
                Key::End => { self.sel = None; self.cursor = self.buf.len(); }
                Key::Enter if multiline => {
                    self.buf.insert(self.cursor, '\n');
                    self.cursor += 1;
                }
                Key::Tab => {
                    self.buf.insert_str(self.cursor, "  ");
                    self.cursor += 2;
                }
                _ => {}
            }
        }
        if !text.is_empty() {
            let mut s = String::new();
            for ch in text.chars() {
                if ch == '\r' {
                    continue;
                }
                if (ch == '\n' || ch == '\t') && !multiline {
                    continue;
                }
                if ch.is_control() && ch != '\n' {
                    continue;
                }
                s.push(ch);
            }
            if !s.is_empty() {
                self.buf.insert_str(self.cursor, &s);
                self.cursor += s.len();
            }
        }
        (self.buf.len(), self.cursor) != before
    }
}

/// 一套界面配色（面板 / 按钮 / 文字 / 强调色），由当前主题或书架蓝生成。
#[derive(Clone, Copy, Debug)]
pub struct Style {
    pub panel: Color,
    pub card: Color,
    pub text: Color,
    pub dim: Color,
    pub faint: Color,
    pub line: Color,
    pub accent: Color,
    pub on_accent: Color,
    pub hover: Color,
    pub press: Color,
    pub danger: Color,
}

impl Style {
    /// 阅读器主题对应的面板配色。
    pub fn from_theme(th: &crate::render::theme::Theme) -> Style {
        let bg = Color::rgb8(th.bg);
        let fg = Color::rgb8(th.fg);
        let dark = th.dark;
        Style {
            panel: if dark { Color::rgb(28, 28, 30) } else { Color::rgb(250, 250, 250) },
            card: if dark { Color::rgb(44, 44, 47) } else { Color::rgb(238, 238, 240) },
            text: if dark { Color::rgb(238, 238, 240) } else { Color::rgb(30, 30, 32) },
            dim: if dark { Color::rgb(160, 160, 165) } else { Color::rgb(110, 110, 116) },
            faint: if dark { Color::rgb(96, 96, 100) } else { Color::rgb(160, 160, 166) },
            line: if dark { Color::rgb(62, 62, 66) } else { Color::rgb(220, 220, 224) },
            accent: Color::rgb(0x65, 0xA7, 0xFF),
            on_accent: Color::white(),
            hover: if dark { Color::rgba(255, 255, 255, 18) } else { Color::rgba(0, 0, 0, 14) },
            press: if dark { Color::rgba(255, 255, 255, 40) } else { Color::rgba(0, 0, 0, 30) },
            danger: Color::rgb(0xE0, 0x5A, 0x4F),
        }
        .with_page_tone(bg, fg)
    }

    fn with_page_tone(self, _bg: Color, fg: Color) -> Style {
        // 避免完全没用到参数：阅读主题面板正文色跟页面字色保持一致的对比度。
        let _ = fg;
        self
    }

    /// 日间书架蓝主题。
    pub fn shelf_blue() -> Style {
        Style {
            panel: Color::rgb(0x65, 0xA7, 0xFF),
            card: Color::rgb(0xF2, 0xF3, 0xF5),
            text: Color::rgb(0x1E, 0x1E, 0x20),
            dim: Color::rgb(0x70, 0x70, 0x76),
            faint: Color::rgb(0xA8, 0xA8, 0xAE),
            line: Color::rgb(0xE2, 0xE3, 0xE6),
            accent: Color::rgb(0x65, 0xA7, 0xFF),
            on_accent: Color::white(),
            hover: Color::rgba(0, 0, 0, 12),
            press: Color::rgba(0, 0, 0, 26),
            danger: Color::rgb(0xE0, 0x5A, 0x4F),
        }
    }
}

/// 矢量图标。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Back,
    Close,
    Search,
    Plus,
    Minus,
    Check,
    ChevronLeft,
    ChevronRight,
    ChevronDown,
    ChevronUp,
    Menu,
    Bookmark,
    BookmarkOn,
    Sun,
    Moon,
    Settings,
    More,
    Sort,
    Import,
    Folder,
    File,
    Refresh,
    Trash,
    Edit,
    Copy,
    Note,
    Info,
    Home,
    User,
    Clock,
}

pub struct Ui<'a> {
    pub surface: &'a mut CpuSurface,
    pub fonts: &'a glyph::Fonts,
    /// 物理像素 / UI 点 = density * ui_scale。
    pub scale: f32,
    /// 物理像素 / 排版 dp = 窗口缩放因子。
    pub density: f32,
    /// 屏幕宽高（UI 点）。
    pub w: f32,
    pub h: f32,
    pub input: &'a mut Input,
    /// 当前裁切（物理像素，左闭右开）。
    pub clip: (i32, i32, i32, i32),
    clip_stack: Vec<(i32, i32, i32, i32)>,
    hits: Vec<(u64, Rect)>,
    /// 置位后本帧后续 hit / locker 不再登记也不响应（收起动画中的浮层用）。
    hit_frozen: bool,
}


impl<'a> Ui<'a> {
    pub fn begin(
        surface: &'a mut CpuSurface,
        fonts: &'a glyph::Fonts,
        density: f32,
        ui_scale: f32,
        input: &'a mut Input,
    ) -> Ui<'a> {
        let density = if density > 0.1 { density } else { 1.0 };
        let scale = (density * ui_scale.clamp(0.5, 3.0)).max(0.1);
        let (sw, sh) = surface.size();
        let w = sw as f32 / scale;
        let h = sh as f32 / scale;
        input.begin_frame(scale, w, h);
        Ui {
            surface,
            fonts,
            scale,
            density,
            w,
            h,
            input,
            clip: (0, 0, sw as i32, sh as i32),
            clip_stack: Vec::new(),
            hits: Vec::with_capacity(128),
            hit_frozen: false,
        }
    }

    pub fn finish(self) {
        self.input.end_frame(&self.hits, self.scale);
    }

    /// 登记一个可点控件并返回本帧交互状态。
    pub fn hit(&mut self, id: u64, r: Rect) -> Response {
        if self.hit_frozen {
            return Response { id, hover: false, down: false, clicked: false, dragging: false, drag_dx: 0.0, drag_dy: 0.0 };
        }
        self.hits.push((id, r));
        let inp = &*self.input;
        let active = inp.active == Some(id);
        Response {
            id,
            hover: r.contains(inp.ptr),
            down: active && inp.down,
            clicked: inp.click == Some(id),
            dragging: active && inp.down && inp.active_moved,
            drag_dx: if active { inp.move_delta.0 } else { 0.0 },
            drag_dy: if active { inp.move_delta.1 } else { 0.0 },
        }
    }

    /// 只登记不让出点击（用于面板背景遮罩：登记后落在其上的点击归它）。
    pub fn blocker(&mut self, id: u64, r: Rect) -> Response {
        self.hit(id, r)
    }

    /// 本帧剩余部分不再登记任何可点控件（正在收起、只剩残影的浮层）。
    pub fn freeze_hits(&mut self) {
        self.hit_frozen = true;
    }

    /// 指针是否落在某个 UI 矩形内（UI 点）。
    pub fn ptr_in(&self, r: Rect) -> bool {
        r.contains(self.input.ptr)
    }

    /// 惯性滚动 / 拖动滚动条：返回本帧位移已应用到 `st` 的 Response。
    /// `wheel` 也在这里处理（桌面滚轮）。
    pub fn drag_scroll(&mut self, id: u64, view: Rect, content_h: f32, st: &mut f32) -> Response {
        let resp = self.hit(id, view);
        let max = (content_h - view.h).max(0.0);
        if resp.dragging {
            *st -= resp.drag_dy;
        }
        if resp.hover && self.input.scroll.abs() > 0.01 {
            *st -= self.input.scroll;
        }
        *st = st.clamp(0.0, max);
        resp
    }

    pub fn push_clip(&mut self, r: Rect) {
        let p = self.phys_rect(r);
        let c = self.clip;
        self.clip_stack.push(c);
        self.clip = (p.0.max(c.0), p.1.max(c.1), p.2.min(c.2), p.3.min(c.3));
    }

    pub fn pop_clip(&mut self) {
        if let Some(c) = self.clip_stack.pop() {
            self.clip = c;
        }
    }

    /// 以 `x0,y0,x1,y1`（UI 点）临时裁切执行一段绘制。
    pub fn with_clip(&mut self, r: Rect, f: impl FnOnce(&mut Self)) {
        self.push_clip(r);
        f(self);
        self.pop_clip();
    }

    /// 安全按钮：圆角矩形底 + 居中文字。
    pub fn button(
        &mut self,
        id: u64,
        r: Rect,
        label: &str,
        bg: Color,
        fg: Color,
        px: f32,
        radius: f32,
    ) -> bool {
        self.button_ex(id, r, label, bg, fg, px, radius, true)
    }

    /// 可指定是否粗体的按钮；`radius = 0` 画直角矩形。
    pub fn button_ex(
        &mut self,
        id: u64,
        r: Rect,
        label: &str,
        bg: Color,
        fg: Color,
        px: f32,
        radius: f32,
        bold: bool,
    ) -> bool {
        let resp = self.hit(id, r);
        let bg = if resp.down {
            bg.mix(Color::black(), 0.18)
        } else if resp.hover && resp.hover != resp.down && false {
            bg
        } else {
            bg
        };
        if bg.a() > 0 {
            if radius <= 0.01 {
                self.fill_rect(r, bg);
            } else {
                self.fill_round_rect(r, radius, bg);
            }
        }
        self.text_center(label, r.cx(), r.cy(), px, fg, bold);
        resp.clicked
    }

    /// 纯文字按钮（无底色，按下 / 悬停时有一块淡色反馈）。
    pub fn text_button(
        &mut self,
        id: u64,
        r: Rect,
        label: &str,
        fg: Color,
        hover_bg: Color,
        px: f32,
        bold: bool,
    ) -> bool {
        let resp = self.hit(id, r);
        if resp.down || (resp.hover && self.input.down == false && false) {
            self.fill_round_rect(r, 6.0, hover_bg);
        } else if resp.hover && hover_bg.a() > 0 {
            self.fill_round_rect(r, 6.0, hover_bg);
        }
        self.text_center(label, r.cx(), r.cy(), px, fg, bold);
        resp.clicked
    }

    /// 图标按钮：点击反馈圆底 + 居中矢量图标。
    pub fn icon_button(&mut self, id: u64, r: Rect, icon: Icon, color: Color, size: f32) -> bool {
        let resp = self.hit(id, r);
        if resp.down {
            self.fill_round_rect(r.inset(4.0), 8.0, Color::rgba(0, 0, 0, 40));
        }
        self.icon(icon, r.cx(), r.cy(), size, color, (size * 0.085).clamp(1.4, 2.4));
        resp.clicked
    }

    /// 加减步进器：`[ − ]  数值  [ + ]`，返回 -1 / 0 / +1。替代所有滑条。
    pub fn stepper(
        &mut self,
        id: u64,
        r: Rect,
        value: &str,
        can_dec: bool,
        can_inc: bool,
        st: &Style,
    ) -> i8 {
        let btn_w = (r.h * 1.15).min(52.0).max(40.0);
        let lr = Rect::new(r.x, r.y, btn_w, r.h);
        let rr = Rect::new(r.right() - btn_w, r.y, btn_w, r.h);
        self.fill_round_rect(r, 8.0, st.card);
        let rl = self.hit(id ^ 0x5100, lr);
        let rrsp = self.hit(id ^ 0x5101, rr);
        if rl.down {
            self.fill_round_rect(lr.inset(2.0), 6.0, st.press);
        }
        if rrsp.down {
            self.fill_round_rect(rr.inset(2.0), 6.0, st.press);
        }
        // 分隔线
        self.fill_rect(Rect::new(lr.right(), r.y + 8.0, 1.0, r.h - 16.0), st.line);
        self.fill_rect(Rect::new(rr.x - 1.0, r.y + 8.0, 1.0, r.h - 16.0), st.line);
        let dim = st.faint;
        self.icon(Icon::Minus, lr.cx(), lr.cy(), r.h * 0.36, if can_dec { st.text } else { dim }, 2.0);
        self.icon(Icon::Plus, rr.cx(), rr.cy(), r.h * 0.36, if can_inc { st.text } else { dim }, 2.0);
        self.text_center(value, r.cx(), r.cy(), (r.h * 0.40).clamp(13.0, 16.0), st.text, true);
        if rl.clicked && can_dec {
            -1
        } else if rrsp.clicked && can_inc {
            1
        } else {
            0
        }
    }

    /// 滑条：细轨道 + 填充 + 圆形滑钮；按下 / 拖动时按指针横坐标取值（不要求精准数值）。
    /// 返回当前值（未操作时原值返回）。`enabled=false` 时只画不响应。
    pub fn slider(&mut self, id: u64, r: Rect, value: f32, min: f32, max: f32, accent: Color, track: Color, knob: Color, enabled: bool) -> f32 {
        let dead = Rect::new(-8.0, -8.0, 0.0, 0.0);
        let resp = self.hit(id, if enabled { r.inset(-8.0) } else { dead });
        let cy = r.cy();
        let h = 3.0;
        let x0 = r.x + 8.0;
        let x1 = (r.right() - 8.0).max(x0 + 1.0);
        let span = (max - min).max(1e-6);
        let mut v = value.clamp(min, max);
        if resp.dragging || resp.down {
            let p = self.input.ptr;
            if p.x >= r.x - 10.0 && p.x <= r.right() + 10.0 && p.y >= r.y - 12.0 && p.y <= r.bottom() + 12.0 {
                v = (min + (p.x - x0) / (x1 - x0) * span).clamp(min, max);
            }
        }
        let k = ((v - min) / span).clamp(0.0, 1.0);
        let kx = x0 + (x1 - x0) * k;
        self.fill_round_rect(Rect::new(x0, cy - h * 0.5, x1 - x0, h), h * 0.5, track);
        if k > 0.005 {
            self.fill_round_rect(Rect::new(x0, cy - h * 0.5, kx - x0, h), h * 0.5, accent);
        }
        self.fill_circle(kx, cy, 9.0, Color::rgba(0, 0, 0, 46));
        self.fill_circle(kx, cy, 7.5, knob);
        v
    }

    /// 开关：返回新值（未点击时原值）。
    /// 胶囊轨道 + 圆形滑钮，走抗锯齿 SDF 填充（UI 缩放下边缘也平滑无锯齿）。
    pub fn toggle(&mut self, id: u64, r: Rect, on: bool, accent: Color) -> bool {
        self.toggle_enabled(id, r, on, accent, true)
    }

    /// 开关（可禁用交互但仍按原位置正常绘制；面板滑动/跟手拖动时控件保持可见、不变形）。
    pub fn toggle_enabled(&mut self, id: u64, r: Rect, on: bool, accent: Color, enabled: bool) -> bool {
        let dead = Rect::new(-8.0, -8.0, 0.0, 0.0);
        let resp = self.hit(id, if enabled { r } else { dead });
        let h = r.h.min(26.0);
        let w = h * 1.8;
        let track = Rect::new(r.cx() - w * 0.5, r.cy() - h * 0.5, w, h);
        let bg = if on { accent } else { Color::rgba(128, 128, 132, 110) };
        self.fill_round_rect(track, h * 0.5, bg);
        let pad = 2.0;
        let side = (h - pad * 2.0).max(4.0);
        let kx = if on { track.right() - pad - side * 0.5 } else { track.x + pad + side * 0.5 };
        self.fill_circle(kx, track.cy(), side * 0.5, Color::white());
        if resp.clicked {
            !on
        } else {
            on
        }
    }

    /// 分段选择器：返回新选中下标（未点击返回 None）。
    pub fn segmented(
        &mut self,
        id: u64,
        r: Rect,
        labels: &[&str],
        sel: usize,
        st: &Style,
    ) -> Option<usize> {
        if labels.is_empty() {
            return None;
        }
        self.fill_round_rect(r, 8.0, st.card);
        let n = labels.len() as f32;
        let iw = r.w / n;
        let mut out = None;
        for (i, label) in labels.iter().enumerate() {
            let cell = Rect::new(r.x + iw * i as f32, r.y, iw, r.h);
            let resp = self.hit(id.wrapping_add(0x1000 + i as u64), cell);
            if i == sel {
                self.fill_round_rect(cell.inset(2.5), 6.0, st.accent);
            }
            let col = if i == sel { st.on_accent } else { st.text };
            self.text_center(label, cell.cx(), cell.cy(), (r.h * 0.36).clamp(12.0, 15.0), col, i == sel);
            if resp.clicked {
                out = Some(i);
            }
        }
        out
    }

    /// 直角分段选择器（划线样式用）：`sel = None` 表示尚未激活，任何一格都不高亮；
    /// 点任意一格返回 `Some(i)`（包括点当前已选格），便于「点一下样式才真正落划线」。
    pub fn segmented_square(
        &mut self,
        id: u64,
        r: Rect,
        labels: &[&str],
        sel: Option<usize>,
        st: &Style,
    ) -> Option<usize> {
        if labels.is_empty() {
            return None;
        }
        self.fill_rect(r, st.card);
        let n = labels.len() as f32;
        let iw = r.w / n;
        let mut out = None;
        for (i, label) in labels.iter().enumerate() {
            let cell = Rect::new(r.x + iw * i as f32, r.y, iw, r.h);
            let resp = self.hit(id.wrapping_add(0x1000 + i as u64), cell);
            if sel == Some(i) {
                self.fill_rect(cell.inset(2.0), st.accent);
            }
            let col = if sel == Some(i) { st.on_accent } else { st.text };
            self.text_center(label, cell.cx(), cell.cy(), (r.h * 0.36).clamp(12.0, 15.0), col, false);
            if resp.clicked {
                out = Some(i);
            }
        }
        out
    }

    /// 单行文本输入：画底、边框（聚焦时强调色）、文字与光标；返回是否被点击聚焦。
    /// 把文字行内相对 x（UI 点）换成 `buf` 的字符边界字节下标；
    /// `text_x` 为 `buf[0]` 左边缘，`px` 字号。
    fn text_index_at_x(&self, buf: &str, x: f32, text_x: f32, px: f32) -> usize {
        let mut best = 0usize;
        let mut best_d = f32::INFINITY;
        for (i, _) in buf.char_indices() {
            let cx = text_x + self.text_w(&buf[..i], px, false);
            let d = (cx - x).abs();
            if d < best_d {
                best_d = d;
                best = i;
            }
        }
        let end_x = text_x + self.text_w(buf, px, false);
        if (end_x - x).abs() < best_d {
            best = buf.len();
        }
        best
    }

    /// `text_input` 的扩展版：返回 `(clicked, long_pressed)`。
    /// 长按（按住 ~0.45s 不动）用于选中全部内容并弹出复制浮窗。
    pub fn text_input_ex(
        &mut self,
        id: u64,
        r: Rect,
        edit: &mut Edit,
        hint: &str,
        focused: bool,
        st: &Style,
        px: f32,
    ) -> (bool, bool) {
        let resp = self.hit(id, r);
        let held = resp.down && !resp.dragging && edit.sel_drag.is_none()
            && (self.input.time - self.input.press_time_ui) >= 0.45;
        self.fill_round_rect(r, 8.0, st.card);
        if focused {
            self.stroke_round_rect(r, 8.0, 1.5, st.accent);
        }
        let pad = 10.0;
        let tr = Rect::new(r.x + pad, r.y, (r.w - pad * 2.0).max(4.0), r.h);
        // 选区柄命中判定（在 clip 外基于输入框坐标）：柄画在选区两端下方，
        // 允许在输入框边缘外一点抓到。
        let mut text_x = tr.x;
        if !edit.buf.is_empty() {
            let cw = self.text_w(&edit.buf[..edit.cursor.min(edit.buf.len())], px, false);
            if cw > tr.w - 2.0 {
                text_x = tr.right() - 2.0 - cw;
            }
        }
        let handle_pos = edit.sel.map(|(a, b)| {
            let (a, b) = (a.min(edit.buf.len()), b.min(edit.buf.len()));
            (
                text_x + self.text_w(&edit.buf[..a], px, false),
                text_x + self.text_w(&edit.buf[..b], px, false),
            )
        });
        // 按下时优先抓选区柄（比长按全选、点击优先）。柄画在输入框内部底边，
        // 因此点柄不会落到「点输入框以外 → 提交改名」。
        let mut hit_handle = false;
        if let Some((ax, bx)) = handle_pos {
            if self.input.press_started {
                let p = self.input.ptr;
                let y_ok = p.y >= r.y && p.y <= r.bottom();
                if y_ok && (p.x - ax).abs() <= 10.0 {
                    edit.sel_drag = Some(false);
                    hit_handle = true;
                } else if y_ok && (p.x - bx).abs() <= 10.0 {
                    edit.sel_drag = Some(true);
                    hit_handle = true;
                }
            }
        }
        // 按下落在文本窗内空白（既不是手柄也不是选中区域）→ 取消选择并收起复制浮窗。
        let handle_pos = if self.input.press_started && !hit_handle && r.contains(self.input.ptr) {
            edit.sel = None;
            edit.sel_drag = None;
            None
        } else {
            handle_pos
        };
        // 拖动柄：把指针 x 换算成字符边界，更新对应端（另一端固定）
        if let Some(which) = edit.sel_drag {
            if self.input.down {
                let idx = self.text_index_at_x(&edit.buf, self.input.ptr.x, text_x, px);
                let (a, b) = edit.sel.unwrap_or((0, 0));
                edit.sel = Some(if which { (a.min(idx), idx) } else { (idx, b.max(idx)) });
            } else {
                edit.sel_drag = None;
            }
        }
        self.push_clip(tr);
        let cy = r.cy();
        let mut caret_x = tr.x;
        if edit.buf.is_empty() {
            if !hint.is_empty() {
                self.text_left(hint, tr.x, cy, px, st.faint, false);
            }
        } else {
            // 光标跟手：文字太长时只显示光标附近的一段（从右往左裁剪）。
            let x = text_x;
            let cw = self.text_w(&edit.buf[..edit.cursor.min(edit.buf.len())], px, false);
            // 选区高亮（蓝底），绘制在文字下方
            if let Some((a, b)) = edit.sel {
                let (a, b) = (a.min(edit.buf.len()), b.min(edit.buf.len()));
                if a < b {
                    let ax = x + self.text_w(&edit.buf[..a], px, false);
                    let bx = x + self.text_w(&edit.buf[..b], px, false);
                    let bh = px * 1.35;
                    self.fill_rect(Rect::new(ax, cy - bh * 0.5, (bx - ax).max(1.0), bh), Color::rgba(0x65, 0xA7, 0xFF, 110));
                }
            }
            self.text_left(&edit.buf, x, cy, px, st.text, false);
            caret_x = x + cw;
        }
        // 输入法组合文本（拼音/候选）：紧跟光标显示并加下划线，不写入 edit.buf。
        // winit 隐藏了系统组合窗口，必须自己绘制，否则用输入法打字时看不到正在输入的内容。
        let pre = if focused { self.input.preedit.clone() } else { String::new() };
        let has_pre = !pre.is_empty();
        if has_pre {
            let pw = self.text_w(&pre, px, false);
            let px0 = if caret_x + pw > tr.right() {
                (tr.right() - pw).max(tr.x)
            } else {
                caret_x
            };
            self.text_left(&pre, px0, cy, px, st.text, false);
            self.fill_rect(Rect::new(px0, cy + px * 0.62, pw, 1.2), st.accent);
            caret_x = px0 + pw;
        }
        if focused {
            // 光标闪烁（0.5s 开 / 0.5s 关）；组合期常亮，方便看清插入位置；有选区时隐藏光标。
            let blink_on = edit.sel.is_none() && (has_pre || self.input.time.fract() < 0.5);
            if blink_on && caret_x <= tr.right() + 1.0 {
                let bh = px * 1.15;
                self.fill_rect(Rect::new(caret_x, cy - bh * 0.5, 1.5, bh), st.accent);
            }
        }
        self.pop_clip();
        // 选区两端拖动柄（蓝色小圆点），画在输入框内部底边，仅聚焦且有选区时显示。
        if focused {
            if let Some((ax, bx)) = handle_pos {
                for (hx, is_end) in [(ax, false), (bx, true)] {
                    let active_here = edit.sel_drag == Some(is_end);
                    let col = if active_here { st.accent } else { Color::rgb(0x4A, 0x90, 0xE8) };
                    self.fill_circle(hx, r.bottom() - 5.0, 4.0, col);
                }
            }
        }
        (resp.clicked, held)
    }

    pub fn text_input(
        &mut self,
        id: u64,
        r: Rect,
        edit: &mut Edit,
        hint: &str,
        focused: bool,
        st: &Style,
        px: f32,
    ) -> bool {
        self.text_input_ex(id, r, edit, hint, focused, st, px).0
    }

    /// 文本域左对齐、垂直居中绘制（自动裁切到 `max_w`，超出加省略号）。返回绘制宽度。
    pub fn text_trunc(
        &mut self,
        s: &str,
        x: f32,
        cy: f32,
        max_w: f32,
        px: f32,
        color: Color,
        bold: bool,
    ) -> f32 {
        let shown = self.fit_text(s, max_w, px, bold);
        self.text_left(&shown, x, cy, px, color, bold)
    }

    /// 把字符串裁到 `max_w` 内（超出以 … 结尾）。
    pub fn fit_text(&self, s: &str, max_w: f32, px: f32, bold: bool) -> String {
        if self.text_w(s, px, bold) <= max_w {
            return s.to_string();
        }
        let ell = "…";
        let ew = self.text_w(ell, px, bold);
        let mut out = String::new();
        let mut w = 0.0;
        for ch in s.chars() {
            let cw = self.text_w(ch.encode_utf8(&mut [0u8; 4]), px, bold);
            if w + cw + ew > max_w {
                break;
            }
            out.push(ch);
            w += cw;
        }
        out.push('…');
        out
    }

    pub fn fill(&mut self, color: Color) {
        let (w, h) = self.surface.size();
        self.surface.fill_rect(
            crate::platform::cpu::Rect::new(0, 0, w, h),
            color.premul(),
        );
    }

    /// 调色板：4 个预设高亮色。
    pub fn hl_palette() -> [[u8; 3]; 4] {
        [
            [0xFF, 0x72, 0x00],
            [0x2B, 0x6C, 0xB0],
            [0x2E, 0xA0, 0x6A],
            [0xD9, 0x4B, 0x6A],
        ]
    }
}