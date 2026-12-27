//! 应用外壳：winit 收事件 → 内置 CPU UI 层直接画进 CPU 帧缓冲 → [`Presenter`] 上屏。
//!
//! 去掉 egui 之后整条链路只剩「事件 → 状态 → 直接画像素」：
//! - 输入由 [`crate::ui::Input`] 统一维护（指针在物理像素，帧内换算 UI 点）；
//! - 每帧 [`crate::ui::Ui`] 直接往 [`CpuSurface`] 上画控件与页面；
//! - 上屏仍是桌面 softbuffer / 安卓 ANativeWindow，不依赖 GL/EGL。
//!
//! 界面代码在 `app::ui` 下按屏幕拆开：书架 / 阅读器 / 设置 / 导入 / 公共组件。

pub mod ui;
#[cfg(windows)]
mod winborder;

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize};
use winit::event::{ElementState, Ime, MouseScrollDelta, TouchPhase, WindowEvent};
#[cfg(not(target_os = "android"))]
use winit::event::MouseButton;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key as WKey, ModifiersState, NamedKey};
#[cfg(not(target_os = "android"))]
use winit::window::Icon;
use winit::window::{Window, WindowId, WindowLevel};

use crate::epub::Book;
use crate::importer::ImportUi;
use crate::library::Library;
use crate::platform::cpu::CpuSurface;
use crate::platform::Presenter;
use crate::reader::{self, Reader};
use crate::render::prefetch::PagePrefetcher;
use crate::render::{glyph, Renderer};
use crate::settings::{books_dir, Bookmarks, Highlights, Progress, Settings};
use crate::ui as ui_layer;
use crate::ui::Pic;

/// 窗口 + 上屏后端 + 软件帧缓冲。安卓切后台回来时整组重建，
/// 阅读状态 / 排版结果 / 插图缓存 / 页面位图都留在 [`App`] 上。
pub struct Gfx {
    pub presenter: Box<dyn Presenter>,
    pub surface: CpuSurface,
}

/// 书架侧整屏页面。
#[derive(Clone, PartialEq, Debug)]
pub enum View {
    Shelf,
    Import,
    Settings,
    Detail(PathBuf),
    Delete(PathBuf),
    Sort,
    /// 移动到：把选中的书放回主书架 / 放进某个文件夹 / 归入新建文件夹。
    MoveTo,
    /// 文件夹页（点书架上的文件夹进入，`String` 为文件夹名）。
    Folder(String),
}

/// 书架长按拖拽：浮起的书格 / 文件夹跟手移动，松手落位（换位 / 合并文件夹 / 放入文件夹）。
#[derive(Clone, Debug)]
pub struct ShelfDrag {
    /// 正在拖的书路径；拖的是文件夹时为空。
    pub path: PathBuf,
    /// 正在拖的文件夹名（拖的是书时为 None）。
    pub folder: Option<String>,
    /// 手指相对书格左上角的抓取偏移（UI 点）。
    pub off_x: f32,
    pub off_y: f32,
    /// 浮层尺寸（UI 点，与书格相同）。
    pub w: f32,
    pub h: f32,
    /// 长按拿起浮起动画进度 0→1（约 0.16s），用于缩放/阴影与原格空位反馈。
    pub lift: f32,
    /// 浮层当前左上角（UI 点）。
    pub x: f32,
    pub y: f32,
    /// 拿起瞬间的浮层原点：`moved` 用相对它累计位移判断，慢速多步拖拽也能触发。
    pub start_x: f32,
    pub start_y: f32,
    pub moved: bool,
    pub start: f64,
}

/// 书架上一次按在书格 / 文件夹上的按压（跨帧，用于 300ms 长按判定）。
#[derive(Clone, Debug)]
pub struct ShelfPress {
    /// 书路径；按在文件夹上时为空。
    pub path: PathBuf,
    /// 文件夹名；按在书上时为 None。
    pub folder: Option<String>,
    pub t0: f64,
    pub pos: ui_layer::Pos,
    pub cell: crate::ui::Rect,
}

/// 目录树里长按折叠 / 展开的按压状态。
#[derive(Clone, Debug)]
pub struct TocPress {
    /// 目录节点 key（只在有子项的节点上记录）。
    pub key: String,
    pub t0: f64,
}

/// 侧边栏列表滚动条的滑块拖动状态。
pub struct DrawerSbDrag {
    /// 起手时按压点相对滑块顶部的偏移（保证拖动不跳变）。
    pub grab_dy: f32,
    /// 起手时的列表区域（拖动期间内容高度 / 视口不变，直接缓存）。
    pub body: ui_layer::Rect,
    pub content_h: f32,
}

/// 目录跳转待后台线程解析 / 排版的目标章（未预载章节走异步跳转，不阻塞侧边栏收起）。
#[derive(Clone, Debug)]
pub struct PendingJump {
    pub seq: u64,
    pub chapter: usize,
    pub anchor: String,
    /// 书签 / 笔记跳转目标偏移（目录锚点在后台已解析好，走 `anchor` 字段）。
    pub offset: Option<usize>,
    pub sig: u64,
    pub key: String,
}

/// 侧边目录树扁平化后的一行（缓存复用）。
#[derive(Clone, Debug)]
pub struct TocRow {
    pub depth: usize,
    pub title: String,
    pub ch: Option<usize>,
    pub anchor: String,
    /// 折叠状态持久化用 key（`book.id::href`，保持与旧配置兼容）。
    pub key: String,
    /// 当前条目高亮用的唯一标识（同 href 的多个目录条目也不撞 key）。
    pub uniq: String,
    pub has_kids: bool,
    pub open: bool,
}

/// 高亮笔记编辑面板的会话状态。
#[derive(Clone, Debug)]
pub struct NoteEdit {
    pub ch: usize,
    pub a: usize,
    pub b: usize,
    /// 正在编辑已有高亮时的原区间（提交时会把旧区间删掉）。
    pub seed: Option<(usize, usize)>,
    pub text: ui_layer::Edit,
    pub color: [u8; 3],
    pub style: u8,
    pub scroll: f32,
    /// 由点中已有划线打开的编辑（区间可变，提交时把旧区间撤掉）；长按新划线为 false。
    pub carried: bool,
    /// 新选区是否已经通过点击样式「激活」成划线：
    /// false = 默认只选中内容，不画预览线、点外面直接取消选中不保存。
    pub active: bool,
}

/// 手指按在阅读画布上的一次按压（跨帧）。
#[derive(Clone, Debug)]
pub struct CanvasPress {
    pub x0: f32,
    pub y0: f32,
    pub t0: f64,
    pub zone: u8,
    /// 0 画布 / 1 菜单遮罩 / 2 选区手柄 / 3 选区内部 / 4 高亮
    pub layer: u8,
    /// 0 未定 / 1 横向 / 2 纵向
    pub axis: i8,
    pub moved: bool,
    pub long_fired: bool,
    pub hl_idx: Option<usize>,
}

/// 跟手翻页状态（横拖）。
#[derive(Clone, Debug)]
pub struct DragTurn {
    pub dir: i8,
    /// 当前位移（UI 点）：下一页为负（往左拖），上一页为正。
    pub fx: f32,
    pub apex: f32,
    pub vx: f32,
    /// 最近一次更新 vx 的时刻：松手前停手越久，衰减后的初速度越接近 0。
    pub vx_t: f64,
    /// 手指当前位置（UI 点）与卷角位置（是否下角），仿真卷页网格用。
    pub touch_x: f32,
    pub touch_y: f32,
    pub is_bottom: bool,
    pub neighbor: Option<Arc<Pic>>,
    pub neighbor_key: Option<u64>,
    /// 反方向邻页：拖回起点另一侧时直接换向（旧 egui 的 tex/alt 互换），
    /// 无需松手重新起拖，也不会在边沿锁死整次手势。
    pub alt: Option<Arc<Pic>>,
    pub alt_key: Option<u64>,
    /// 换向过：回弹/提交阈值要更严格，避免刚过起点 1~2dp 松手就误翻反方向。
    pub switched: bool,
    /// 等待邻页纹理就绪的起始时间（后台还没画完时先冻住画面，超时再同步兜底）。
    pub wait_start: f64,
    pub release: Option<ReleaseAnim>,
}

#[derive(Clone, Copy, Debug)]
pub struct ReleaseAnim {
    pub t0: f64,
    pub from: f32,
    pub to: f32,
    pub commit: bool,
    pub dur: f64,
    /// 松手瞬间的手指速度（fx 变化率，UI dp/s），用于 Hermite 补完曲线保持速度连续。
    pub v0: f32,
}

/// 点按 / 按键触发的整页翻页动画。
#[derive(Clone, Debug)]
pub struct TurnAnim {
    pub dir: i8,
    pub t0: f64,
    pub dur: f64,
    pub neighbor: Option<Arc<Pic>>,
    pub neighbor_key: Option<u64>,
    /// 邻页还没就绪时的等待起点：等待期间不推进动画，避免起手跳帧/图片回抖。
    pub wait_start: f64,
}

/// 图片放大视图状态：原图 + 按显示尺寸 Lanczos 重采样的纹理 + 缩放/平移位置（沿用旧 egui 逻辑）。
pub struct ZoomView {
    pub src: Arc<tiny_skia::Pixmap>,
    pub tex: Option<Arc<Pic>>,
    pub tex_size: (u32, u32),
    /// 原图的 1/2、1/4… 预缩放层（懒构建）。缩放时从最接近目标尺寸的一层做快速重采样，
    /// 不再每次从原图整张跑 Lanczos，避免滚轮/按钮缩放卡顿。
    pub mips: Vec<Arc<Pic>>,
    pub natural: (u32, u32),
    /// UI 点 / 图像像素；1/ui.scale 时与屏幕物理像素 1:1。
    pub scale: f32,
    pub fit: bool,
    pub offset: (f32, f32),
    pub ui_until: f64,
    /// 底部工具栏当前是否显示（用于到期后只唤醒一帧把它收起）。
    pub bar_shown: bool,
    /// 长按打开时手指还按在屏幕上：松手前不响应拖动 / 点击，也不借松手那次点击续时，
    /// 避免工具条被长按残余输入反复刷新到数秒后才收起。
    pub await_release: bool,
}

/// 复用缓存阅读器时必须完全一致的输入：书路径 + 影响排版/分页的全部设置 + 视口尺寸。
#[derive(Clone, PartialEq)]
pub(crate) struct ReaderStamp {
    path: std::path::PathBuf,
    size: u32,
    font: String,
    spacing: u32,
    para_gap: u32,
    pad_x: u32,
    pad_y: u32,
    indent: usize,
    w: u32,
    h: u32,
}

impl ReaderStamp {
    /// 临时诊断：把 stamp 关键字段展开成可读文本（f32 同时给位模式，便于比对 ULP 级差异）。
    fn brief(&self) -> String {
        format!(
            "path={} size={:?} font={} sp={:?} gap={:?} pad=({:?},{:?}) ind={} wh=({:?} bits {:08x},{:?} bits {:08x})",
            self.path.display(),
            f32::from_bits(self.size),
            self.font,
            f32::from_bits(self.spacing),
            f32::from_bits(self.para_gap),
            f32::from_bits(self.pad_x),
            f32::from_bits(self.pad_y),
            self.indent,
            f32::from_bits(self.w),
            self.w,
            f32::from_bits(self.h),
            self.h,
        )
    }
}

/// 侧边栏书签 / 笔记行长按弹出的删除菜单目标。
#[derive(Clone, Debug)]
pub enum DrawerDelMenu {
    Mark {
        key: String,
        ch: usize,
        off: usize,
        x: f32,
        y: f32,
        t0: f64,
    },
    Note {
        key: String,
        ch: usize,
        start: usize,
        end: usize,
        x: f32,
        y: f32,
        t0: f64,
    },
}

pub struct App {
    /// 返回书架后保留最近一次打开的阅读器：同一本书、排版与视口都没变时再次打开
    /// 直接复用已解析的 Book / 当前章版面 / 页数统计进度，不再同步重新打开 EPUB、重排首章。
    pub(crate) cached_reader: Option<(ReaderStamp, Reader)>,
    pub gfx: Option<Gfx>,
    pub window: Option<Rc<Window>>,
    pub input: ui_layer::Input,
    pub time: f64,
    pub t0: Instant,
    pub density: f32,
    /// 最近一次客户区物理尺寸（create_window / resize_surface 时更新）。
    /// open_path 由书架点击在 build_ui 里触发，那时 self.gfx 已被 paint() take 走，
    /// 不能临时读 surface，排版视口只能用这里缓存的尺寸。
    pub client_px: (u32, u32),
    pub settings: Settings,
    pub lib: Library,
    pub progress: Progress,
    pub marks: Bookmarks,
    pub notes: Highlights,
    /// 全书页数磁盘缓存：重开同一本书、排版未变时直接恢复，不重排整本。
    pub pages_memo: crate::settings::PageCache,
    pub cur_key: String,
    pub reader: Option<Reader>,
    pub renderer: Option<Renderer>,
    pub font_db: Arc<fontdb::Database>,
    pub fonts_list: Vec<String>,
    pub lib_rx: Option<Receiver<Library>>,
    pub last_save: Instant,

    // ---- 页缓存 / 预载 ----
    pub canvas: Option<Arc<Pic>>,
    pub canvas_key: Option<u64>,
    pub canvas_missing: Option<u64>,
    /// 当前画布是否带「划线笔记实时预览」：这种画布每拖一下选区就变一次，不能进页缓存，
    /// 也不能让旧帧把正常页挤掉，否则拖手柄会反复整页重组 + 淘汰缓存。
    pub canvas_transient: bool,
    /// 无划线底图缓存：`(base_key, 图)`。切划线颜色/样式时只在这张底图上叠画划线，不必重排版整页文字。
    pub canvas_base: Option<(u64, Arc<Pic>)>,
    pub page_cache: Vec<(u64, Arc<Pic>)>,
    pub prefetcher: Option<PagePrefetcher>,
    /// 邻章后台预载线程：HTML/CSS 解析、图片尺寸探测、排版都不再占 UI 线程。
    pub chapter_prefetch: Option<reader::chprefetch::ChapterPrefetcher>,
    /// 已发出的邻章预载请求：`(seq, 方向 ±1, 目标章, 排版签名)`，用于丢弃过期结果。
    pub pre_pending: Vec<(u64, i32, usize, u64)>,
    /// 异步目录跳转：等待后台线程解析目标章，完成后接管为当前章。
    pub pending_jump: Option<PendingJump>,
    pub prefetch_slots: Vec<u64>,
    pub prefetch_fail: Vec<u64>,
    pub prefetch_view: Option<(usize, Arc<reader::ReaderView>)>,
    pub prefetch_gen: u64,
    pub prefetch_wait: Vec<u64>,
    pub prefetch_last: f64,
    pub nav_dir: i8,

    // ---- 阅读界面状态 ----
    pub reading: bool,
    pub bars_shown: bool,
    pub bars_t: f32,
    pub show_panel: bool,
    pub panel_t: f32,
    pub panel_page: usize,
    pub sidebar: bool,
    pub sidebar_t: f32,
    /// 抽屉开合动画：起点 / 目标 / 起始时刻 / 时长（秒）；`sidebar_anim=false` 时由拖动直接控制 sidebar_t。
    pub sidebar_from: f32,
    pub sidebar_to: f32,
    pub sidebar_t0: f64,
    pub sidebar_dur: f32,
    pub sidebar_anim: bool,
    /// 抽屉 1:1 拖拽状态：(按下的 x, y, 按下时的 sidebar_t, 时刻)。
    pub drawer_drag: Option<(f32, f32, f32, f64)>,
    /// 正在水平拖动抽屉（松手时按速度 / 位置决定开合）。
    pub drawer_dragging: bool,
    /// ZYTabView 指示条橡皮筋动画：旧 tab / 新 tab / 起始时刻。
    pub tab_ind_from: f32,
    pub tab_ind_to: f32,
    pub tab_ind_t0: f64,
    /// 侧边目录最近一次绘制时的面板宽（拖动判定用）。
    pub drawer_panel_w: f32,
    /// 打开目录后需要把当前章滚到可见（只做一次）。
    pub drawer_scroll_to_current: bool,
    pub toc_tab: u8,
    pub toc_scroll: f32,
    /// 侧边栏列表滚动条：最后一次活动（滚动 / 悬停 / 拖动）的时刻，0.5 秒后 0.2 秒渐隐。
    pub drawer_sb_t: f64,
    /// 滑块拖动状态：起手时按压点相对滑块顶部的偏移。
    pub drawer_sb_drag: Option<DrawerSbDrag>,
    /// 上一帧的列表滚动量：检测内容滚动以点亮滚动条。
    pub drawer_sb_last: f32,
    /// 上一帧滚动条命中带（供侧边栏左右收起手势排除滑块起手）。
    pub drawer_sb_band: Option<ui_layer::Rect>,
    pub show_search: bool,
    pub search_q: String,
    pub search_edit: ui_layer::Edit,
    pub search_focus: bool,
    pub search_hits: Vec<(usize, usize)>,
    pub search_idx: usize,
    pub search_ch: Option<usize>,
    pub search_dirty: bool,
    /// 搜索防抖：打字停止到这个时刻后才真正扫本章（避免每个字都重算 + 重渲染）。
    pub search_due: f64,
    pub search_scroll: f32,
    pub settings_open: bool,
    pub settings_scroll: f32,
    pub settings_sub: u8,
    pub font_scroll: f32,
    pub slot_edit: Option<(usize, ui_layer::Edit)>,
    /// 排版槽位命名输入框的焦点：`(槽位, 是否聚焦)`。
    pub slot_focus: Option<(usize, bool)>,
    /// 底部设置面板内容区的滚动量。
    pub panel_scroll: f32,
    /// 笔记编辑框是否持有输入法焦点。
    pub note_focus: bool,
    /// 笔记编辑框光标闪烁计时基准（最近一次聚焦/输入的时间）。
    pub note_cursor_t: f64,
    /// 上一帧笔记光标是否可见（用于到期唤醒后只在相位翻转时补一帧）。
    pub note_cursor_shown: bool,
    /// 界面缩放步进防抖：连续点击时只更新待应用值，空闲 80ms 后一次性改 `settings.ui_scale`，
    /// 避免每一下点击都重栅格化整页字形 / 重排界面。
    pub ui_scale_pending: Option<f32>,
    pub ui_scale_pending_at: f64,
    /// 设置 / 阅读进度延迟落盘：交互停止约 0.35s 后由 about_to_wait 合并写一次，
    /// 连点开关、亮度 ±、拖动滑条时不再每一下都同步写盘。
    pub settings_dirty_at: Option<f64>,
    pub progress_dirty_at: Option<f64>,
    /// 开书记录的「最近阅读」只先更新内存，退出/挂起前再写 library.txt，避免开书同步磁盘 I/O。
    pub library_dirty: bool,
    /// 重绘请求计数（仅用于回归验证「点击后在同一帧里请求了下一帧」，无窗口的 harness 也能测）。
    pub redraw_requests: std::cell::Cell<u64>,
    /// 进度条拖动中的预览进度 (0..=1)。
    pub seek_drag: Option<f32>,
    /// 拖动进度条跳转前的位置 (章, 页, 时间)，用于松手后的「返回」浮窗。
    pub seek_from: Option<(usize, usize, f64)>,
    /// 面板底部分页标签的切换动画起点（旧页 → 新页，已简化为直接切换）。
    pub panel_prev: usize,
    /// 第 2 页字体下拉选择窗是否展开（选项为「自动」+ fonts_list）。
    pub font_pick_open: bool,
    /// 字体下拉列表的滚动量。
    pub font_pick_scroll: f32,
    /// 第 2 页「自定义排版」子面板是否展开。
    pub typo_edit: bool,
    /// 第 1 页「自定义主题」子面板是否展开（背景 / 字体色板 + 3 槽）。
    pub theme_edit: bool,
    /// 主题条横向拖动偏移（px，0..max）。
    pub theme_scroll: f32,
    /// 自定义主题取色器状态：HSV（色相 0..360 / 饱和 / 明度）与当前取色目标（false=背景, true=字体）。
    pub theme_h: f32,
    pub theme_s: f32,
    pub theme_v: f32,
    pub theme_pick_fg: bool,
    /// 设置面板内容区横拖切页：是否按住拖动中 / 累计水平位移 / 方向（0 未定, 2 横向, 3 放弃）。
    pub panel_swipe_on: bool,
    pub panel_swipe_dx: f32,
    pub panel_swipe_axis: u8,
    /// 松手后的吸附动画：当前位移（px）、目标位移（0 / ±w）、是否动画中。
    pub panel_slide: f32,
    pub panel_slide_target: f32,
    pub panel_slide_anim: bool,

    // ---- 浮窗（上下文菜单 / 划线编辑 / 便签）----
    pub menu: Option<ui_layer::Pos>,
    pub note_pos: Option<ui_layer::Pos>,
    /// 划线笔记浮窗被拖动后的自定义位置 (左上角 UI 坐标)；None 时按选区自动定位。
    pub note_win: Option<(f32, f32)>,
    pub note_peek: Option<(usize, usize, String, ui_layer::Pos)>,
    pub note_rect: Option<crate::ui::Rect>,
    pub note_closed: bool,
    /// 下拉手势当前位移（UI 点，正数），松手时用于加/减书签。
    pub drag_down: Option<f32>,
    /// 纵向过伸松手回弹：(方向 1=下拉 -1=上拉, 起始时刻, 起始位移)。
    pub stretch_back: Option<(i8, f64, f32)>,

    // ---- 书架过伸回弹 ----
    pub shelf_over: f32,
    pub shelf_over_from: f32,
    pub shelf_over_t0: f64,
    pub shelf_over_anim: bool,

    // ---- 选区 / 笔记 / 浮层 ----
    pub sel_handle: Option<u8>,
    pub sel_fixed: Option<usize>,
    pub long_sel: bool,
    pub press: Option<CanvasPress>,
    pub note_edit: Option<NoteEdit>,
    /// 弹注浮窗：(注释正文, 打开时刻, 点击位置的 UI 点坐标)。
    pub aside: Option<(String, f64, crate::ui::Pos)>,
    pub zoom: Option<ZoomView>,

    // ---- 翻页动画 / 手势 ----
    pub turn: Option<TurnAnim>,
    pub drag_turn: Option<DragTurn>,
    /// 本次翻页缓存下来的邻页页眉/页脚标签：(方向, 标题, 页码, 是否书签)。
    pub nb_lbl: Option<(i8, String, String, bool)>,
    pub v_drag: Option<f32>,
    pub exit_anim: Option<(f64, f32)>,
    /// 翻页落地后的「点划线」防误触冷却到期时刻（避免连续翻页时误弹笔记窗）。
    pub turn_tap_guard: f64,
    /// 主书架按返回 / Home / Esc 的二次确认退出：(首次按压时刻, 确认截止时刻)。
    pub exit_confirm_at: f64,
    pub exit_confirm_until: f64,
    /// 二次确认后延迟真正退出程序的时刻（留出提示与按键抖动缓冲）。
    pub quit_at: Option<f64>,
    /// 书签列表的书签位置缓存：(chapter, offset) -> (全书页码, 总页数, 全书百分比)。
    pub marks_loc: HashMap<(usize, usize), (usize, usize, f32)>,

    // ---- 通用 ----
    pub toast: Option<(String, f64)>,
    /// 当前提示的显示时长（普通 1.9s；拖入加入 / 已存在延长 0.5s → 2.4s）。
    pub toast_dur: f64,
    pub error: Option<String>,
    pub clipboard: Option<String>,
    pub typo_dirty: bool,
    pub typo_at: f64,

    // ---- 书架 ----
    pub shelf_tab: u8,
    pub shelf_scroll: f32,
    /// 滚轮目标位置：主书架滚动对目标做逐帧指数逼近，滚轮不再一格一格硬跳。
    pub shelf_scroll_target: f32,
    /// 无标题栏模式下按住左键的起点与时间：长按 0.35s 不动后进入系统拖动窗口。
    pub borderless_hold: Option<(f64, f32, f32)>,
    pub shelf_edit: bool,
    pub shelf_edit_at: f64,
    /// 退回主书架后的短暂防误触时间：这段时间内书架格子的点击 / 长按都不响应，
    /// 防止关闭文件夹、详情或阅读页的同一/连击手势落到书籍上。
    pub shelf_tap_guard: f64,
    pub shelf_sel: BTreeSet<PathBuf>,
    pub shelf_press: Option<ShelfPress>,
    /// 编辑态在书格上按下后已开始移动（不再是长按）：本次按住期间不跟手重绘、
    /// 也不做滚动（编辑态禁滚动），画圈移动时不触发无意义整帧重绘。
    pub shelf_ptr_inert: bool,
    /// 长按后拿起拖拽中的书格 / 文件夹（None = 没在拖）。
    pub shelf_drag: Option<ShelfDrag>,
    /// 长按进入编辑态 / 拖拽落位的那次按压：抬指不算点击。
    pub shelf_lp_done: bool,
    /// 目录树长按折叠 / 展开的按压状态（按住不动 0.45s 触发）。
    pub toc_press: Option<TocPress>,
    /// 目录长按已触发：这次抬指不算点击跳转。
    pub toc_lp_done: bool,
    /// 目录树扁平化缓存：折叠集/换书变化才重建，避免每帧深拷贝与重复查章。
    pub toc_flat: Vec<TocRow>,
    pub toc_flat_sig: Option<(String, u64)>,
    /// 最近点击的目录条目 key：同一目标的多个条目（同章同页）用它区分当前高亮。
    pub toc_active_key: Option<String>,
    /// 文件夹页的滚动量。
    pub folder_scroll: f32,
    // ---- 文件夹页独立过伸回弹（不与主书架共用）----
    pub folder_over: f32,
    pub folder_over_from: f32,
    pub folder_over_t0: f64,
    pub folder_over_anim: bool,
    /// 文件夹页编辑态（长按书 / 长按原地松手弹出：顶部蓝色操作栏 + 选择徽标 + 底栏删除）。
    pub folder_edit: bool,
    pub folder_edit_at: f64,
    /// 文件夹重命名输入状态：`(原文件夹名, Edit)`。
    pub folder_rename: Option<(String, ui_layer::Edit)>,
    pub folder_rename_focus: bool,
    /// 文件夹页底图快照（压暗的静态书架背景），避免每帧重画整排封面。
    /// 只存顶部 20% 的物理像素条（文件夹内容区 80% 是不透明底色，全屏存图既慢又浪费内存）。
    pub folder_bg: Option<(String, u32, u32, Arc<Pic>)>,
    /// 点击文件夹进入时请求：等主书架这一帧完整画完（含顶栏/底栏）再截顶部背景条，
    /// 省掉进入文件夹那一帧再整页重画一次主书架。
    pub folder_snap_req: Option<String>,
    /// 文件夹页整尺寸封面批量预解码的上次触发键（文件夹名、物理宽高）：只在切换文件夹 / 改窗口尺寸时跑一次。
    pub folder_sched_key: Option<(String, u32, u32)>,
    /// 拖拽悬停在可合并 / 可移入目标上的停留时长（秒）与目标键 `(hi, 是否文件夹)`：
    /// 默认落点是调整顺序；在目标上停住一小会儿才切换成「移入文件夹 / 合并为文件夹」。
    pub shelf_drag_dwell: f32,
    pub shelf_drag_dwell_key: Option<(usize, bool)>,
    /// 文件夹页改名复用的命中标记 `(name, sw, sh, scroll_q)`；改名只重画顶部输入条，
    /// 内容区保持上一帧像素不动，无需保存整屏快照。
    pub folder_frame: Option<(String, u32, u32)>,
    /// 主书架编辑态「无徽标」底图快照：快速重复选中/取消时只贴底图 + 重画徽标，
    /// 不整排重画封面。元组：`(done_seq, sw, sh, scroll_q, cols, n_items, hover_i64, pic, badges)`，
    /// `badges` 为每个可见书格的徽标圆心 `(cx, cy, path)`。
    pub shelf_edit_bg: Option<(u64, u32, u32, i32, usize, usize, i64, Arc<Pic>, Vec<(f32, f32, PathBuf)>)>,
    /// 拖拽挤出位置动画：每个顶层/文件夹内条目当前与目标槽位（相对内容原点 x,y）。
    pub drag_slots: Vec<(f32, f32, f32, f32)>,
    /// 槽位挤出动画是否还在收敛（用于 needs_frame：静止按住拖拽时不再 60fps 空转）。
    pub drag_slots_anim: bool,
    pub my_scroll: f32,
    pub covers: crate::app::ui::cover::CoverCache,
    /// 已消费到的封面缓存写入序号：后台解出新封面后驱动补帧。
    pub covers_seen: u64,
    /// 上一次因封面到货触发的重绘时刻：限频（~50ms）补帧，避免解码期间 60fps 连续整屏重绘。
    pub cover_last_redraw: Option<Instant>,
    /// 最近一次窗口尺寸变化时刻：封面解码防抖，拖动缩放期间不逐帧重解。
    pub resize_t0: Option<Instant>,
    pub view: View,
    pub view_scroll: f32,
    /// 进入删除确认前的视图（主书架或文件夹页），删除/取消后回到它。
    pub del_return_view: Option<View>,
    pub del_file: bool,
    pub sort_scroll: f32,
    pub import: Option<ImportUi>,
    pub backups: Option<Vec<(String, PathBuf)>>,
    pub backups_scroll: f32,
    pub cover_target: Option<PathBuf>,
    /// 书籍详情浮窗（参考阅读器BookDetailFrameLayout）：多选时可按顺序左右滑切换的书单 / 当前下标 / 拖动状态。
    pub detail_list: Vec<PathBuf>,
    pub detail_idx: usize,
    pub detail_swipe_on: bool,
    pub detail_swipe_dx: f32,
    /// 多本详情左右滑切换的平滑过渡动画（松手后从当前位移缓动到目标页，结束时再切 detail_idx）。
    pub detail_anim: bool,
    pub detail_anim_t0: f64,
    pub detail_anim_from: f32,
    pub detail_anim_to: f32,
    pub detail_anim_target: Option<usize>,
    /// 浮窗打开时刻：避免打开那一帧的点击立刻穿透到遮罩把浮窗关掉。
    pub detail_t0: f64,
    /// 书籍详情背景整帧快照（打开浮窗时拍一次，之后每帧贴图，不再重画书架，也避免底层书格误收点击）。
    pub detail_bg: Option<(u32, u32, Arc<Pic>)>,
    /// 书籍详情元信息缓存（书名 / 作者 / 文件大小）：避免每次弹窗都去 fs::metadata。
    pub detail_meta: HashMap<PathBuf, (String, String, u64)>,
    /// 「移动到」打开前所在的文件夹（None = 主书架），返回时回到原处。
    pub move_back_folder: Option<String>,

    // ---- 窗口 / 系统 ----
    pub pending_open: Option<PathBuf>,
    pub quit: bool,
    pub perm_asked: bool,
    pub ime_on: bool,
    /// 是否已在启动空闲期预热过系统 IME 组件（见 about_to_wait）。
    pub ime_prewarmed: bool,
    pub ime_want: Option<ui_layer::Pos>,
    pub ime_at: Option<(f64, f64)>,
    /// 长按输入框弹出的「复制 / 全选」浮窗：`(选中的文本, x, y, 打开时刻)`。
    pub text_sel_menu: Option<(String, f32, f32, f64)>,
    /// 侧边栏书签 / 笔记行长按弹出的删除菜单。
    pub drawer_del_menu: Option<DrawerDelMenu>,
    /// 侧边栏当前按压是否已经触发过长按菜单（抬指不再算点击）。
    pub drawer_lp_done: bool,
    pub drag_hover: bool,
    pub mods: ModifiersState,
    pub touch_id: Option<u64>,
    pub capture: Option<PathBuf>,
    pub next_anim: Instant,
    /// 动画帧间隔：按当前显示器刷新率计算（60Hz → 16.67ms，120Hz → 8.33ms）。
    pub frame_dur: Duration,
    /// 指针移动触发重绘的节流时间戳（按住画圈/悬停不按事件频率狂刷整帧）。
    pub last_ptr_redraw: Instant,
}

impl App {
    pub fn new() -> App {
        let db = crate::platform::font_db();
        crate::mem_stage("系统字体库");
        let db = Arc::new(db);
        let settings = Settings::load();
        // 内存控制档位先落到全局缓存预算，后面创建渲染器 / 预载线程 / 封面缓存都按它初始化。
        crate::budget::set_mode(crate::budget::MemMode::from_u8(settings.mem_mode));
        let (tx, rx) = channel();
        // 冷启动只做一次书库扫描；封面不再在启动线程里逐本打开 EPUB 全量预提取，
        // 改为书架可见时由封面解码线程按需懒提取，避免启动期间后台长时间抢 CPU。
        std::thread::spawn(move || {
            let lib = Library::scan();
            let _ = tx.send(lib);
        });
        let fonts_list = ui::font_families(&db);
        let settings_page = settings.panel_page.min(3) as usize;
        App {
            gfx: None,
            window: None,
            input: ui_layer::Input::default(),
            time: 0.0,
            t0: Instant::now(),
            density: 1.0,
            client_px: (1, 1),
            settings,
            lib: Library::default(),
            progress: Progress::load(),
            marks: Bookmarks::load(),
            notes: Highlights::load(),
            pages_memo: crate::settings::PageCache::load(),
            cur_key: String::new(),
            reader: None,
            renderer: None,
            font_db: db,
            fonts_list,
            lib_rx: Some(rx),
            last_save: Instant::now(),
            canvas: None,
            canvas_key: None,
            canvas_missing: None,
            canvas_transient: false,
            canvas_base: None,
            page_cache: Vec::new(),
            prefetcher: None,
            chapter_prefetch: None,
            pre_pending: Vec::new(),
            pending_jump: None,
            prefetch_slots: Vec::new(),
            prefetch_fail: Vec::new(),
            prefetch_view: None,
            prefetch_gen: 0,
            prefetch_wait: Vec::new(),
            prefetch_last: 0.0,
            nav_dir: 1,
            reading: false,
            bars_shown: false,
            bars_t: 0.0,
            show_panel: false,
            panel_t: 0.0,
            panel_page: settings_page,
            sidebar: false,
            sidebar_t: 0.0,
            sidebar_from: 0.0,
            sidebar_to: 0.0,
            sidebar_t0: 0.0,
            sidebar_dur: 0.4,
            sidebar_anim: false,
            drawer_drag: None,
            drawer_dragging: false,
            tab_ind_from: 2.0,
            tab_ind_to: 2.0,
            tab_ind_t0: -1.0,
            drawer_panel_w: 0.0,
            drawer_scroll_to_current: false,
            toc_tab: 2,
            toc_scroll: 0.0,
            drawer_sb_t: -100.0,
            drawer_sb_drag: None,
            drawer_sb_last: 0.0,
            drawer_sb_band: None,
            show_search: false,
            search_q: String::new(),
            search_edit: ui_layer::Edit::default(),
            search_focus: false,
            search_hits: Vec::new(),
            search_idx: 0,
            search_ch: None,
            search_dirty: false,
            search_due: 0.0,
            search_scroll: 0.0,
            settings_open: false,
            settings_scroll: 0.0,
            settings_sub: 0,
            font_scroll: 0.0,
            slot_edit: None,
            slot_focus: None,
            panel_scroll: 0.0,
            note_focus: false,
            note_cursor_t: 0.0,
            note_cursor_shown: false,
            ui_scale_pending: None,
            ui_scale_pending_at: 0.0,
            settings_dirty_at: None,
            progress_dirty_at: None,
            library_dirty: false,
            cached_reader: None,
            redraw_requests: std::cell::Cell::new(0),
            seek_drag: None,
            seek_from: None,
            panel_prev: 0,
            font_pick_open: false,
            font_pick_scroll: 0.0,
            typo_edit: false,
            theme_edit: false,
            theme_scroll: 0.0,
            theme_h: 0.0,
            theme_s: 0.0,
            theme_v: 0.0,
            theme_pick_fg: false,
            panel_swipe_on: false,
            panel_swipe_dx: 0.0,
            panel_swipe_axis: 0,
            panel_slide: 0.0,
            panel_slide_target: 0.0,
            panel_slide_anim: false,
            menu: None,
            note_pos: None,
            note_win: None,
            note_peek: None,
            note_rect: None,
            note_closed: false,
            drag_down: None,
            stretch_back: None,
            shelf_over: 0.0,
            shelf_over_from: 0.0,
            shelf_over_t0: 0.0,
            shelf_over_anim: false,
            sel_handle: None,
            sel_fixed: None,
            long_sel: false,
            press: None,
            note_edit: None,
            aside: None,
            zoom: None,
            turn: None,
            drag_turn: None,
            nb_lbl: None,
            v_drag: None,
            exit_anim: None,
            turn_tap_guard: 0.0,
            exit_confirm_at: 0.0,
            exit_confirm_until: 0.0,
            quit_at: None,
            marks_loc: HashMap::new(),
            toast: None,
            toast_dur: 1.9,
            error: None,
            clipboard: None,
            typo_dirty: false,
            typo_at: 0.0,
            shelf_tab: 0,
            shelf_scroll: 0.0,
            shelf_scroll_target: 0.0,
            borderless_hold: None,
            shelf_edit: false,
            shelf_edit_at: 0.0,
            shelf_tap_guard: 0.0,
            shelf_sel: BTreeSet::new(),
            shelf_press: None,
            shelf_ptr_inert: false,
            shelf_drag: None,
            shelf_lp_done: false,
            toc_press: None,
            toc_lp_done: false,
            toc_flat: Vec::new(),
            toc_flat_sig: None,
            toc_active_key: None,
            folder_scroll: 0.0,
            folder_over: 0.0,
            folder_over_from: 0.0,
            folder_over_t0: 0.0,
            folder_over_anim: false,
            folder_edit: false,
            folder_edit_at: 0.0,
            folder_rename: None,
            folder_rename_focus: false,
            folder_bg: None,
            folder_snap_req: None,
            folder_sched_key: None,
            shelf_drag_dwell: 0.0,
            shelf_drag_dwell_key: None,
            folder_frame: None,
            shelf_edit_bg: None,
            drag_slots: Vec::new(),
            drag_slots_anim: false,
            my_scroll: 0.0,
            covers: crate::app::ui::cover::CoverCache::new(),
            covers_seen: 0,
            cover_last_redraw: None,
            resize_t0: None,
            view: View::Shelf,
            view_scroll: 0.0,
            del_return_view: None,
            del_file: false,
            sort_scroll: 0.0,
            import: None,
            backups: None,
            backups_scroll: 0.0,
            cover_target: None,
            detail_list: Vec::new(),
            detail_idx: 0,
            detail_swipe_on: false,
            detail_swipe_dx: 0.0,
            detail_anim: false,
            detail_anim_t0: 0.0,
            detail_anim_from: 0.0,
            detail_anim_to: 0.0,
            detail_anim_target: None,
            detail_t0: 0.0,
            detail_bg: None,
            detail_meta: HashMap::new(),
            move_back_folder: None,
            pending_open: None,
            quit: false,
            perm_asked: false,
            ime_on: false,
            ime_prewarmed: false,
            ime_want: None,
            ime_at: None,
            text_sel_menu: None,
            drawer_del_menu: None,
            drawer_lp_done: false,
            drag_hover: false,
            mods: ModifiersState::empty(),
            touch_id: None,
            capture: None,
            next_anim: Instant::now(),
            frame_dur: Duration::from_micros(16_667),
            last_ptr_redraw: Instant::now(),
        }
    }

    pub fn now(&self) -> f64 {
        self.t0.elapsed().as_secs_f64()
    }

    pub fn redraw(&self) {
        self.redraw_requests.set(self.redraw_requests.get().wrapping_add(1));
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    /// 临时诊断：把开书/收书时的页数缓存命中情况追加到 `log/pages_debug.log`，
    /// 用于定位「重复打开同一本书页脚仍显示 56/…」。确认根因后移除。
    /// 时间戳是 Unix 秒，方便和 pages.txt 的修改时间对齐。
    pub(crate) fn diag_pages_log(&self, msg: &str) {
        use std::io::Write;
        use std::time::{SystemTime, UNIX_EPOCH};
        let t = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let dir = crate::settings::data_dir().join("log");
        if std::fs::create_dir_all(&dir).is_ok() {
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("pages_debug.log"))
            {
                let _ = writeln!(f, "[{t:.3}] {msg}");
            }
        }
    }

    /// 窗口尺寸变化后的封面临时缩放期（约 120ms）：期间使用已有缓存顶替，不发起新的解码。
    pub fn covers_resizing(&self) -> bool {
        self.resize_t0.is_some_and(|t| t.elapsed().as_secs_f64() < 0.12)
    }

    /// 当前是否正显示会用到封面缓存的页面（主书架 / 文件夹页，且不处于「设置」页）。
    pub fn covers_visible(&self) -> bool {
        !self.reading
            && ((matches!(self.view, View::Shelf) && self.shelf_tab == 0)
                || matches!(self.view, View::Folder(_)))
    }

    /// 书架/文件夹页仍有封面在后台解码：只做低频轮询唤醒，不驱动重绘。
    pub fn covers_poll_pending(&self) -> bool {
        self.covers_visible() && self.covers.has_pending()
    }

    /// 输入框聚焦状态同步给系统输入法（安卓软键盘 / 桌面 IME）。
    pub fn set_ime(&mut self, focused: bool, at: Option<ui_layer::Pos>) {
        let Some(w) = &self.window else { return };
        if focused != self.ime_on {
            w.set_ime_allowed(focused);
            self.ime_on = focused;
        }
        if focused {
            if let Some(p) = at {
                // Pos 是 UI 点(dp)；winit 的 set_ime_cursor_area 接收 LogicalPosition，
                // 内部会再乘一次 scale_factor(= density)。这里只能乘 ui_scale，不能乘 density，
                // 否则高 DPI 屏上候选窗坐标被放大 density 倍、跑偏甚至出屏。
                let s = self.settings.ui_scale.clamp(0.5, 3.0);
                let pos = ((p.x * s) as f64, (p.y * s) as f64);
                // 每帧重设 IME 候选窗位置会让中文输入法组合期卡顿；位置没变就不重复通知系统。
                if self.ime_at != Some(pos) {
                    self.ime_at = Some(pos);
                    w.set_ime_cursor_area(
                        LogicalPosition::new(pos.0, pos.1),
                        LogicalSize::new(4.0, 24.0 * s as f64),
                    );
                }
            }
        } else {
            self.ime_at = None;
        }
    }

    /// 切换内存控制档位（「我的 → 内存控制」）：更新全局预算，并立即收紧当前缓存。
    pub fn set_mem_mode(&mut self, mode: u8) {
        let mode = mode.min(crate::budget::MEM_MODE_COUNT - 1);
        self.settings.mem_mode = mode;
        crate::budget::set_mode(crate::budget::MemMode::from_u8(mode));
        let b = crate::budget::current();
        if let Some(r) = &self.renderer {
            r.store.set_budget(b.img_bytes);
        }
        self.trim_page_cache();
        self.covers.trim();
        self.redraw();
    }

    /// 桌面端窗口外观：`borderless` 打开时去掉系统标题栏，但保留 `WS_THICKFRAME`
    /// 细边框；切换前后**客户区（正在显示的页面）的屏幕位置与宽高严格不变**，
    /// 只让窗口外框随标题栏有无自然伸缩，避免阅读页重排/改变大小。
    pub fn apply_window_border(&self) {
        let Some(w) = &self.window else { return };
        let _ = w; // 安卓端只有空实现，显式消费避免 unused warning
        #[cfg(windows)]
        let before_client = {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(h) = w.window_handle() {
                if let RawWindowHandle::Win32(h) = h.as_raw() {
                    let hwnd = h.hwnd.get() as *mut core::ffi::c_void;
                    #[repr(C)]
                    struct RECT {
                        left: i32,
                        top: i32,
                        right: i32,
                        bottom: i32,
                    }
                    #[repr(C)]
                    struct POINT {
                        x: i32,
                        y: i32,
                    }
                    #[link(name = "user32")]
                    extern "system" {
                        fn GetClientRect(hwnd: *mut core::ffi::c_void, r: *mut RECT) -> i32;
                        fn ClientToScreen(hwnd: *mut core::ffi::c_void, p: *mut POINT) -> i32;
                    }
                    unsafe {
                        let mut cr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                        let mut pt = POINT { x: 0, y: 0 };
                        if GetClientRect(hwnd, &mut cr) != 0 && ClientToScreen(hwnd, &mut pt) != 0 {
                            Some((pt.x, pt.y, cr.right - cr.left, cr.bottom - cr.top))
                        } else {
                            None
                        }
                    }
                } else {
                    None
                }
            } else {
                None
            }
        };
        #[cfg(not(windows))]
        let before_client: Option<(i32, i32, i32, i32)> = None;
        #[cfg(all(not(windows), not(target_os = "android")))]
        {
            let _ = w.set_decorations(!self.settings.borderless);
        }
        #[cfg(windows)]
        {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            let Ok(h) = w.window_handle() else { return };
            let RawWindowHandle::Win32(h) = h.as_raw() else { return };
            let hwnd = h.hwnd.get() as *mut core::ffi::c_void;
            #[repr(C)]
            struct RECT {
                left: i32,
                top: i32,
                right: i32,
                bottom: i32,
            }
            #[repr(C)]
            struct POINT {
                x: i32,
                y: i32,
            }
            #[link(name = "user32")]
            extern "system" {
                fn GetWindowLongPtrW(hwnd: *mut core::ffi::c_void, idx: i32) -> isize;
                fn SetWindowLongPtrW(hwnd: *mut core::ffi::c_void, idx: i32, val: isize) -> isize;
                fn GetWindowRect(hwnd: *mut core::ffi::c_void, r: *mut RECT) -> i32;
                fn GetClientRect(hwnd: *mut core::ffi::c_void, r: *mut RECT) -> i32;
                fn ClientToScreen(hwnd: *mut core::ffi::c_void, p: *mut POINT) -> i32;
                fn SetWindowPos(
                    hwnd: *mut core::ffi::c_void,
                    after: *mut core::ffi::c_void,
                    x: i32,
                    y: i32,
                    cx: i32,
                    cy: i32,
                    flags: u32,
                ) -> i32;
            }
            const GWL_STYLE: i32 = -16;
            const WS_CAPTION: isize = 0x00C0_0000;
            const WS_THICKFRAME: isize = 0x0004_0000;
            const WS_MINIMIZEBOX: isize = 0x0002_0000;
            const WS_MAXIMIZEBOX: isize = 0x0001_0000;
            const WS_SYSMENU: isize = 0x0008_0000;
            const SWP_NOSIZE: u32 = 0x0001;
            const SWP_NOMOVE: u32 = 0x0002;
            const SWP_NOZORDER: u32 = 0x0004;
            const SWP_NOACTIVATE: u32 = 0x0010;
            const SWP_FRAMECHANGED: u32 = 0x0020;
            unsafe {
                let mut style = GetWindowLongPtrW(hwnd, GWL_STYLE);
                if self.settings.borderless {
                    // 去掉标题栏（WS_CAPTION 含 WS_BORDER|WS_DLGFRAME），保留可缩放细边框
                    style &= !WS_CAPTION;
                    style |= WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
                } else {
                    style |= WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
                }
                SetWindowLongPtrW(hwnd, GWL_STYLE, style);
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER | SWP_FRAMECHANGED,
                );
                // 无感切换：保持客户区（页面显示区域）在屏幕上的位置与大小不变，
                // 先用当前外框与客户区的差值反推目标外框位置/宽高。
                if let Some((ccx, ccy, ccw, cch)) = before_client {
                    let mut wr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                    let mut cr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                    let mut pt = POINT { x: 0, y: 0 };
                    if GetWindowRect(hwnd, &mut wr) != 0
                        && GetClientRect(hwnd, &mut cr) != 0
                        && ClientToScreen(hwnd, &mut pt) != 0
                    {
                        let deco_l = pt.x - wr.left;
                        let deco_t = pt.y - wr.top;
                        let extra_w = (wr.right - wr.left) - (cr.right - cr.left);
                        let extra_h = (wr.bottom - wr.top) - (cr.bottom - cr.top);
                        SetWindowPos(
                            hwnd,
                            std::ptr::null_mut(),
                            ccx - deco_l,
                            ccy - deco_t,
                            ccw + extra_w,
                            cch + extra_h,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
                // 无标题栏：客户区最外缘 2px 隐形缩放热区（系统光标 + 原生拖拽缩放）。
                winborder::set_enabled(self.settings.borderless);
                winborder::install(hwnd);
            }
        }
        let _ = before_client;
    }

    fn create_window(&mut self, el: &ActiveEventLoop) {
        let attrs = Window::default_attributes().with_title("Sumire");
        #[cfg(not(target_os = "android"))]
        let attrs = {
            let mut attrs = attrs
                .with_inner_size(LogicalSize::new(900.0, 780.0))
                .with_min_inner_size(LogicalSize::new(480.0, 420.0));
            if self.settings.borderless {
                attrs = attrs.with_decorations(false);
            }
            if let Some([x, y, w, h]) = self.settings.win {
                attrs = attrs
                    .with_inner_size(LogicalSize::new(w as f32, h as f32))
                    .with_position(LogicalPosition::new(x as f32, y as f32));
            }
            if let Some(ic) = window_icon() {
                attrs = attrs.with_window_icon(Some(ic));
            }
            attrs
        };
        let window = match el.create_window(attrs) {
            Ok(w) => Rc::new(w),
            Err(e) => {
                self.error = Some(format!("无法创建窗口: {e}"));
                return;
            }
        };
        // 临时诊断：标记一次新的应用会话，方便对齐 pages_debug.log 里的开书记录。
        self.diag_pages_log("==== app start ====");
        let presenter = match make_presenter(&window) {
            Ok(p) => p,
            Err(e) => {
                self.error = Some(e);
                return;
            }
        };
        let size = window.inner_size();
        let surface = CpuSurface::new(size.width.max(1), size.height.max(1));
        self.density = window.scale_factor() as f32;
        self.client_px = (size.width.max(1), size.height.max(1));

        // 渲染器与预载线程不依赖窗口：安卓切后台回来沿用字体与插图缓存。
        if self.renderer.is_none() {
            let base_px = self.settings.size * (96.0 / 72.0);
            let fam = if self.settings.font.is_empty() {
                None
            } else {
                Some(self.settings.font.as_str())
            };
            let fonts = glyph::load(self.font_db.clone(), base_px, fam, fam);
            crate::mem_stage("正文渲染字体");
            let fonts = match fonts {
                Some(f) => f,
                None => {
                    self.error = Some("找不到可用字体".to_string());
                    return;
                }
            };
            self.renderer = Some(Renderer::new(fonts));
            self.prefetcher = self.renderer.as_ref().map(|r| {
                crate::render::prefetch::PagePrefetcher::new(r.fonts.clone(), r.store.clone())
            });
        }
        // 窗口重建（安卓 Surface 丢失 / 旋转）后，按新尺寸重排阅读视口。
        if let Some(r) = &mut self.reader {
            let w = size.width as f32 / self.density.max(0.5);
            let h = size.height as f32 / self.density.max(0.5);
            if (r.w - w).abs() > 0.5 || (r.h - h).abs() > 0.5 {
                r.set_viewport(w.max(1.0), h.max(1.0));
                self.canvas_key = None;
            }
        }
        self.window = Some(window.clone());
        self.refresh_frame_dur();
        self.gfx = Some(Gfx {
            presenter,
            surface,
        });
        self.apply_top();
        self.apply_window_border();
    }

    fn drop_gfx(&mut self) {
        self.gfx = None;
        self.window = None;
        self.ime_on = false;
        self.ime_at = None;
    }

    pub fn apply_top(&self) {
        let Some(w) = &self.window else { return };
        // Windows 上不能走 winit 的 set_window_level：它会重算整套窗口样式
        // （to_window_styles 永远带 WS_CAPTION），把刚去掉标题栏的无边框化又恢复成有边框。
        // 这里直接 SetWindowPos 只改 Z 序，不碰 GWL_STYLE，置顶 / 无边框化互不影响。
        #[cfg(windows)]
        {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(h) = w.window_handle() {
                if let RawWindowHandle::Win32(h) = h.as_raw() {
                    let hwnd = h.hwnd.get() as *mut core::ffi::c_void;
                    #[link(name = "user32")]
                    extern "system" {
                        fn SetWindowPos(
                            hwnd: *mut core::ffi::c_void,
                            after: *mut core::ffi::c_void,
                            x: i32,
                            y: i32,
                            cx: i32,
                            cy: i32,
                            flags: u32,
                        ) -> i32;
                    }
                    const SWP_NOSIZE: u32 = 0x0001;
                    const SWP_NOMOVE: u32 = 0x0002;
                    const SWP_NOACTIVATE: u32 = 0x0010;
                    const SWP_NOOWNERZORDER: u32 = 0x0200;
                    let after = if self.settings.top {
                        (-1isize) as *mut core::ffi::c_void // HWND_TOPMOST
                    } else {
                        (-2isize) as *mut core::ffi::c_void // HWND_NOTOPMOST
                    };
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            after,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                        );
                    }
                    return;
                }
            }
        }
        w.set_window_level(if self.settings.top {
            WindowLevel::AlwaysOnTop
        } else {
            WindowLevel::Normal
        });
    }

    /// 记录窗口位置与逻辑尺寸；有变化时才标脏，等防抖或退出前统一落盘。
    /// 之前 `Moved` 只改内存不标脏：只要没顺手改过别的设置，退出时 settings.txt 不会重写，
    /// 窗口位置/大小就丢了。
    pub fn remember_window_geometry(&mut self, x: i32, y: i32, w: i32, h: i32) {
        if w < 200 || h < 150 {
            return;
        }
        let geo = [x, y, w, h];
        if self.settings.win != Some(geo) {
            self.settings.win = Some(geo);
            self.queue_settings_save();
        }
    }

    fn track_geometry(&mut self) {
        #[cfg(not(target_os = "android"))]
        if let Some(w) = &self.window {
            if let Ok(pos) = w.outer_position() {
                let size = w.inner_size();
                let s = w.scale_factor();
                let geo = [
                    (pos.x as f64 / s).round() as i32,
                    (pos.y as f64 / s).round() as i32,
                    (size.width as f64 / s).round() as i32,
                    (size.height as f64 / s).round() as i32,
                ];
                self.remember_window_geometry(geo[0], geo[1], geo[2], geo[3]);
            }
        }
    }

    fn resize_surface(&mut self) {
        let (Some(gfx), Some(w)) = (&mut self.gfx, &self.window) else {
            return;
        };
        let size = w.inner_size();
        let (sw, sh) = (size.width.max(1), size.height.max(1));
        gfx.surface.resize(sw, sh);
        gfx.presenter.resize(sw, sh);
        self.density = w.scale_factor() as f32;
        self.client_px = (sw, sh);
    }

    /// 进入阅读：打开 EPUB、恢复进度、排版。
    fn reader_stamp(&self, path: &Path, w: f32, h: f32) -> ReaderStamp {
        ReaderStamp {
            path: path.to_path_buf(),
            size: self.settings.size.to_bits(),
            font: self.settings.font.clone(),
            spacing: self.settings.spacing.to_bits(),
            para_gap: self.settings.para_gap.to_bits(),
            pad_x: self.settings.pad_x.to_bits(),
            pad_y: self.settings.pad_y.to_bits(),
            indent: self.settings.indent.round() as usize,
            w: crate::reader::snap_view(w).to_bits(),
            h: crate::reader::snap_view(h).to_bits(),
        }
    }

    /// 完整开书：打开 EPUB、恢复进度、排版当前章、恢复页数缓存。
    fn fresh_reader(&mut self, path: &Path, w: f32, h: f32) -> Option<Reader> {
        let book = match Book::open(path) {
            Ok(b) => b,
            Err(e) => {
                self.error = Some(format!("打开失败: {e}"));
                return None;
            }
        };
        crate::mem_stage("Book::open");
        let id = book.id.clone();
        self.cur_key = if id.is_empty() {
            path.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default()
        } else {
            id
        };
        let renderer = self.renderer.as_mut()?;
        let styles = renderer.build_styles(self.settings.size);
        let mut reader = Reader::new(book, styles, w.max(1.0), h.max(1.0));
        reader.spacing = self.settings.spacing;
        reader.para_gap = self.settings.para_gap;
        reader.pad_x = self.settings.pad_x;
        reader.pad_y = self.settings.pad_y;
        reader.indent = self.settings.indent.round() as usize;
        reader.zone = self.settings.zone;
        let resume = self.progress.get(&self.cur_key).unwrap_or((0, 0));
        if !reader.load_chapter(resume.0) {
            reader.load_chapter(0);
        }
        // load_chapter 已经按当前排版参数完整重排过一次；这里只把滚动定位到上次偏移，
        // 不再 relayout 第二遍（旧代码每次开书都把同一章排版两遍，白白多花一次 CPU）。
        reader.locate_offset(resume.1);
        // 上次统计过的全书页数缓存：排版签名一致就直接恢复（不重排整本）
        let pages_sig = reader.pages_cache_sig();
        let memo_hit = self.pages_memo.get(&self.cur_key, &pages_sig).is_some();
        if let Some(counts) = self.pages_memo.get(&self.cur_key, &pages_sig) {
            let counts = counts.to_vec();
            let ok = reader.restore_pages(&pages_sig, &counts);
            self.diag_pages_log(&format!(
                "fresh book={} sig={pages_sig} memo_hit={memo_hit} restore_ok={ok} chapters={}",
                self.cur_key,
                reader.book.chapters.len()
            ));
        } else {
            self.diag_pages_log(&format!(
                "fresh book={} sig={pages_sig} memo_hit=false → rescan",
                self.cur_key
            ));
        }
        Some(reader)
    }

    pub fn open_path(&mut self, path: &Path) {
        crate::mem_stage("open_path 入口");
        // 阅读页不需要封面预解码；未开始的封面任务直接丢弃，不跟开书抢 CPU。
        self.covers.cancel_pending();
        // 先停掉上一本遗留的后台页预载 / 邻章预载 / 插图解码，再做任何同步解析，
        // 避免旧线程在开书瞬间抢 CPU 放大卡顿。
        self.stop_reading_bg();
        self.resize_t0 = None;
        // 不再因为后台书库扫描没结束就在 UI 线程同步重扫（大书库会明显卡死）；
        // 后台结果到了由 poll_library 接管即可，本文直接用当前书库条目继续开书。
        // 外部引用的书（已在 library.txt 里登记、但不在 books/ 目录）不能每次点开都重新 add()
        // ——add() 会重复 import + ensure_cover + 全量 Library::scan()，这也是「立即点进书籍」的卡顿源。
        let known = self.lib.entries.iter().any(|e| e.path == path);
        let path = if path.starts_with(books_dir()) || known {
            path.to_path_buf()
        } else {
            match self.lib.add(path, None) {
                Some(p) => p,
                None => {
                    self.error = Some("不是 EPUB 文件".to_string());
                    return;
                }
            }
        };
        if self.renderer.is_none() {
            return;
        }
        // 排版坐标 = 物理像素 / density（base dp），正文大小不随界面缩放变化。
        // 注意：open_path 由书架点击在 build_ui 期间触发，此时 self.gfx 已被 paint() take 走，
        // 不能读 gfx.surface——之前会回退成 480×800：先按错尺寸排版+统计，第一帧再被
        // set_viewport 拉回真实尺寸全部重来，页数缓存签名永远对不上，重复开书每次都重扫。
        let (sw, sh) = self.client_px;
        let density = self.density.max(0.5);
        let (w, h) = (sw.max(1) as f32 / density, sh.max(1) as f32 / density);
        let stamp = self.reader_stamp(&path, w, h);
        let prev_key = self.cur_key.clone();
        // 刚从书架返回后立刻重开同一本书：直接复用上次关闭时留存的 Reader，
        // 跳过 EPUB 重解析、首章重排版、页数统计从头再来（也保留未完成的统计进度）。
        let mut reused = false;
        if let Some((cs, mut r)) = self.cached_reader.take() {
            if cs == stamp {
                reused = true;
                r.zone = self.settings.zone;
                let id = r.book.id.clone();
                self.cur_key = if id.is_empty() {
                    path.file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default()
                } else {
                    id
                };
                self.reader = Some(r);
            } else {
                // 临时诊断：复用失败时把两边 stamp 都记下来，定位「重复开书仍显示 56/…」。
                self.diag_pages_log(&format!(
                    "reuse miss: open=[{}] cached=[{}]",
                    stamp.brief(),
                    cs.brief()
                ));
            }
        }
        if self.reader.is_none() {
            match self.fresh_reader(&path, w, h) {
                Some(r) => self.reader = Some(r),
                None => return,
            }
        }
        // 临时诊断：开书当刻的命中/统计状态。
        if let Some(r) = &self.reader {
            let sig = r.pages_cache_sig();
            let memo = self.pages_memo.get(&self.cur_key, &sig).is_some();
            self.diag_pages_log(&format!(
                "open book={} reuse={reused} client=({sw},{sh}) density={density} wh=({},{}) sig={sig} memo={memo} pending={}",
                self.cur_key,
                r.w,
                r.h,
                r.pages_pending()
            ));
        }
        let same_book = prev_key == self.cur_key;
        // 预载线程绑定当前 renderer 字体与图片库；每次开书重建，旧书任务随旧对象一起丢弃。
        self.prefetcher = self
            .renderer
            .as_ref()
            .map(|r| PagePrefetcher::new(r.fonts.clone(), r.store.clone()));
        self.chapter_prefetch = Some(reader::chprefetch::ChapterPrefetcher::new());
        self.pre_pending.clear();
        self.pending_jump = None;
        self.reading = true;
        self.canvas_key = None;
        self.canvas_missing = None;
        self.canvas = None;
        self.canvas_base = None;
        // 同一本书返回后立刻重开：保留按书 id 分键的页缓存，首屏直接命中；
        // 换书时清掉旧页缓存，避免占预算 / 误命中。
        if !same_book {
            self.page_cache.clear();
        }
        self.bars_shown = false;
        self.bars_t = 0.0;
        self.show_panel = false;
        self.panel_t = 0.0;
        self.sidebar = false;
        self.sidebar_t = 0.0;
        self.show_search = false;
        self.settings_open = false;
        self.press = None;
        self.turn = None;
        self.drag_turn = None;
        self.v_drag = None;
        self.drag_down = None;
        self.stretch_back = None;
        self.exit_anim = None;
        self.note_edit = None;
        self.aside = None;
        self.zoom = None;
        // 最近阅读排序立即更新内存，library.txt 延迟到退出/挂起前再写，避免开书同步磁盘 I/O。
        self.lib.touch_open_mem(&path);
        self.library_dirty = true;
        // 重新打开书籍 / 重启恢复时，确保当前阅读位置对应的目录条目是展开可见的。
        self.expand_toc_to_current();
        self.redraw();
    }

    /// 停止阅读期的后台工作：页预载线程（丢弃排队队列）、插图解码队列（清空待解码任务）。
    pub fn stop_reading_bg(&mut self) {
        self.prefetcher = None;
        self.chapter_prefetch = None;
        self.pre_pending.clear();
        self.pending_jump = None;
        self.prefetch_slots.clear();
        self.prefetch_fail.clear();
        self.prefetch_view = None;
        self.prefetch_wait.clear();
        if let Some(r) = &mut self.renderer {
            r.cancel_pending_images();
        }
    }

    /// 全书页数统计完成后写进内存 memo / `pages.txt`（未完成或已是最新则什么都不做）。
    pub fn sync_pages_memo(&mut self) {
        if !self.reading {
            return;
        }
        let ready = match self.reader.as_mut() {
            Some(r) => r.pages_counts_final().map(|counts| (r.pages_cache_sig(), counts)),
            None => None,
        };
        let Some((sig, counts)) = ready else { return };
        let key = self.cur_key.clone();
        let stale = self
            .pages_memo
            .get(&key, &sig)
            .map(|c| c != counts.as_slice())
            .unwrap_or(true);
        if stale {
            self.pages_memo.put(&key, &sig, &counts);
            // 临时诊断：全书统计完成并落盘的时刻。
            self.diag_pages_log(&format!(
                "scan done book={key} sig={sig} chapters={} saved",
                counts.len()
            ));
        }
    }

    /// 返回书架：保存进度并关闭阅读器。
    pub fn close_book(&mut self) {
        // 若统计是在最后一帧绘制阶段刚完成的，立即落盘，避免页数缓存丢失、下次重开又重算。
        self.sync_pages_memo();
        self.stop_reading_bg();
        self.persist();
        if let Some(mut r) = self.reader.take() {
            // 丢弃邻章预载版面和临时交互状态；保留已解析的 Book、当前章版面与页数统计进度，
            // 同一本书紧接着再打开时直接复用（快速循环打开/返回不再同步重开+重排）。
            r.clear_preload();
            r.sel = None;
            r.press = None;
            r.seek_pending = None;
            let pending = r.pages_pending();
            let stamp = self.reader_stamp(&r.book.path, r.w, r.h);
            let brief = stamp.brief();
            self.cached_reader = Some((stamp, r));
            // 临时诊断：收书时留存的缓存阅读器状态。
            self.diag_pages_log(&format!(
                "close book={} pending={pending} cached=[{brief}]",
                self.cur_key
            ));
        }
        self.reading = false;
        self.canvas = None;
        self.canvas_base = None;
        self.canvas_key = None;
        self.canvas_missing = None;
        // 保留 page_cache（键里含书 id）：立即重开同一本书可以首屏命中，换书时再清。
        self.sidebar = false;
        self.sidebar_t = 0.0;
        self.show_panel = false;
        self.panel_t = 0.0;
        self.bars_shown = false;
        self.bars_t = 0.0;
        self.show_search = false;
        self.settings_open = false;
        self.zoom = None;
        self.note_edit = None;
        self.aside = None;
        self.turn = None;
        self.drag_turn = None;
        self.v_drag = None;
        self.drag_down = None;
        self.stretch_back = None;
        self.exit_anim = None;
        self.press = None;
        self.sel_handle = None;
        self.sel_fixed = None;
        self.toast = None;
        self.typo_dirty = false;
        self.shelf_scroll = self.shelf_scroll.max(0.0);
        self.shelf_scroll_target = self.shelf_scroll;
        // 阅读返回一律直接回主书架（即使是从文件夹/详情里打开的），不保留文件夹浮层状态。
        self.view = View::Shelf;
        self.shelf_edit = false;
        self.shelf_sel.clear();
        self.folder_scroll = 0.0;
        self.folder_over = 0.0;
        self.folder_over_from = 0.0;
        self.folder_over_anim = false;
        self.folder_edit = false;
        self.folder_rename = None;
        self.folder_rename_focus = false;
        self.folder_bg = None;
        self.folder_frame = None;
        // 返回阅读页后书籍格子必须立刻可点：之前这里保留 0.38s 防误触计时，
        // 快速「开书 → 返回 → 再开书」时点击被静默吞掉，主观上就是卡顿/点不动。
        // 阅读页返回不存在点击穿透（返回按钮/手势与书架格子不在同一命中层），无需延迟。
        self.shelf_tap_guard = 0.0;
        self.shelf_press = None;
        self.shelf_drag = None;
        self.drag_slots.clear();
        self.shelf_lp_done = false;
        // 关键：返回书架必须在同一帧末尾立刻请求重绘。否则点击返回发生在绘制阅读页期间，
        // 本帧已经上屏，要等下一次鼠标移动/计时器才画书架，表现为「时不时返回卡一下 / 不立刻返回」。
        self.redraw();
        // 不再在返回时同步 Library::scan()：那会对书库里每本 EPUB 重新打开 ZIP/OPF/TOC、
        // 读写 library/folders，既阻塞 UI 又产生无谓 I/O。书库内存态已由 touch_open 更新。
    }

    /// 保存当前阅读进度（翻页/自动保存调用：只写 progress.txt，不重复写书库与设置）。
    pub fn persist(&mut self) {
        // 关闭 / 挂起前先把还没到防抖时间的界面缩放落到设置里，避免丢最后一档。
        if let Some(nv) = self.ui_scale_pending.take() {
            self.settings.ui_scale = nv.clamp(crate::settings::UI_SCALE_MIN, crate::settings::UI_SCALE_MAX);
        }
        // 阅读进度只依赖 Reader 的版面状态（章节 + 偏移），不依赖 gfx；
        // 之前这里要求 gfx 在场，导致点「返回」关书（发生在 build_ui 里、gfx 已被 take）
        // 时进度永远不落盘，只能等退出程序才保存。
        if let Some(r) = &mut self.reader {
            let id = self.cur_key.clone();
            let ch = r.chapter;
            let off = r.top_offset();
            let pct = r.book_percent_cached();
            self.progress.set(&id, ch, off, pct);
            self.progress_dirty_at = Some(self.now());
        }
    }

    /// 标记设置需要落盘（不在点击 / 拖动当帧同步写盘）。
    pub fn queue_settings_save(&mut self) {
        self.settings_dirty_at = Some(self.now());
    }

    /// 立即把延迟队列里的设置 / 阅读进度写盘（退出、挂起、关闭窗口前调用）。
    pub fn flush_deferred_saves(&mut self) {
        if self.library_dirty {
            self.library_dirty = false;
            self.lib.flush_meta();
        }
        if self.settings_dirty_at.take().is_some() {
            self.settings.save();
        }
        self.progress_dirty_at = None;
        self.progress.flush();
    }

    pub fn autosave(&mut self) {
        if self.last_save.elapsed() >= Duration::from_secs(8) {
            self.last_save = Instant::now();
            self.persist();
        }
    }

    /// 收到冷启动扫描结果返回 true（调用方负责重绘 / 继续等待）；还没好返回 false。
    pub fn poll_library(&mut self) -> bool {
        let Some(rx) = &self.lib_rx else { return false };
        match rx.try_recv() {
            Ok(lib) => {
                // 扫描线程只发一次；先释放 receiver，避免后续重复轮询。
                self.lib_rx = None;
                // 阅读中只同步书库元数据，不打断当前书。
                if self.reading {
                    self.lib = lib;
                    return true;
                }
                self.lib = lib;
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.lib_rx = None;
                false
            }
        }
    }

    /// 渲染或调整排版后再让当前页重画。
    pub fn invalidate_canvas(&mut self) {
        self.canvas_key = None;
        self.canvas_missing = None;
        // 旧画布若来自实时预览，下帧不能进缓存；但缓冲仍可原地复用。
    }

    /// 设置里改了字号 / 行距 / 页边距 / 主题等：防抖 120ms 后统一应用排版。
    pub fn mark_read_style(&mut self, now: f64) {
        self.typo_dirty = true;
        self.typo_at = now;
        self.invalidate_canvas();
    }

    /// 立刻把排版参数应用到当前书（点击步进器的下一帧就会走到这里）。
    pub fn apply_read_style(&mut self) {
        self.typo_dirty = false;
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
        self.prefetch_slots.clear();
        self.pre_pending.clear();
        self.prefetch_view = None;
        self.prefetch_fail.clear();
        self.page_cache.clear();
        self.invalidate_canvas();
    }

    /// 换字体（设置里选完字体后调用）：重载正文字体 + 预载线程 + 重排。
    pub fn reload_fonts(&mut self) {
        let px = self.settings.size * (96.0 / 72.0);
        let fam = if self.settings.font.is_empty() {
            None
        } else {
            Some(self.settings.font.as_str())
        };
        let fonts = glyph::load(self.font_db.clone(), px, fam, fam);
        if let (Some(f), Some(r)) = (fonts, self.renderer.as_mut()) {
            r.set_fonts(f);
        }
        self.prefetcher = self.renderer.as_ref().map(|r| {
            crate::render::prefetch::PagePrefetcher::new(r.fonts.clone(), r.store.clone())
        });
        self.pre_pending.clear();
        self.prefetch_slots.clear();
        self.prefetch_view = None;
        self.prefetch_fail.clear();
        self.page_cache.clear();
        self.invalidate_canvas();
        if let Some(r) = &mut self.reader {
            r.clear_preload();
        }
    }

    /// 写剪贴板：安卓走 JNI / Windows 走 Win32 写系统剪贴板，同时记一份应用内兜底。
    pub fn clip_set(&mut self, text: &str) {
        self.clipboard = Some(text.to_string());
        #[cfg(target_os = "android")]
        {
            crate::platform::clip::set_text(text);
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = crate::platform::sysclip::set_text(text);
        }
    }

    pub fn clip_get(&mut self) -> Option<String> {
        #[cfg(target_os = "android")]
        {
            if let Some(t) = crate::platform::clip::get_text() {
                if !t.is_empty() {
                    self.clipboard = Some(t.clone());
                    return Some(t);
                }
            }
        }
        #[cfg(not(target_os = "android"))]
        {
            if let Some(t) = crate::platform::sysclip::get_text() {
                if !t.is_empty() {
                    self.clipboard = Some(t.clone());
                    return Some(t);
                }
            }
        }
        self.clipboard.clone()
    }

    pub fn toast(&mut self, msg: impl Into<String>) {
        self.toast_dur = 1.9;
        self.toast = Some((msg.into(), self.time));
    }

    /// 拖入加入 / 已存在提示：比普通提示多显示 0.5 秒（2.4s）。
    pub fn toast_long(&mut self, msg: impl Into<String>) {
        self.toast_dur = 2.4;
        self.toast = Some((msg.into(), self.time));
    }

    // ---------------- 窗口事件 ----------------

    fn on_pointer_move(&mut self, x: f32, y: f32) {
        if let Some((_, hx, hy)) = self.borderless_hold {
            let s = (self.density * self.settings.ui_scale.clamp(0.5, 3.0)).max(0.1);
            let d = ((x - hx).powi(2) + (y - hy).powi(2)).sqrt();
            // 按下后 0.35s 内明显移动 → 当成普通手势，不再触发拖动窗口
            if d > 7.0 * s {
                self.borderless_hold = None;
            }
        }
        self.input.move_to(x, y);
    }

    fn on_press(&mut self, x: f32, y: f32) {
        let t = self.now();
        self.input.press(x, y, t);
    }

    fn on_release(&mut self, x: f32, y: f32) {
        let t = self.now();
        self.input.release(x, y, t);
    }

    fn handle_key(&mut self, event: winit::event::KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        let ctrl = self.mods.control_key();
        let mut named = false;
        match &event.logical_key {
            WKey::Named(NamedKey::Escape) => {
                self.input.push_key(ui_layer::Key::Escape);
                self.input.back = true;
                named = true;
            }
            WKey::Named(NamedKey::BrowserBack) => {
                self.input.back = true;
                named = true;
            }
            WKey::Named(NamedKey::Enter) => {
                self.input.push_key(ui_layer::Key::Enter);
                named = true;
            }
            WKey::Named(NamedKey::Backspace) => {
                self.input.push_key(ui_layer::Key::Backspace);
                named = true;
            }
            WKey::Named(NamedKey::Delete) => {
                self.input.push_key(ui_layer::Key::Delete);
                named = true;
            }
            WKey::Named(NamedKey::ArrowLeft) => {
                self.input.push_key(ui_layer::Key::Left);
                named = true;
            }
            WKey::Named(NamedKey::ArrowRight) => {
                self.input.push_key(ui_layer::Key::Right);
                named = true;
            }
            WKey::Named(NamedKey::ArrowUp) => {
                self.input.push_key(ui_layer::Key::Up);
                named = true;
            }
            WKey::Named(NamedKey::ArrowDown) => {
                self.input.push_key(ui_layer::Key::Down);
                named = true;
            }
            WKey::Named(NamedKey::Tab) => {
                self.input.push_key(ui_layer::Key::Tab);
                named = true;
            }
            WKey::Named(NamedKey::Home) => {
                // 没有输入框聚焦时，Home 键当「返回」用（安卓遥控 / 键盘 Home）；编辑文字时仍是行首。
                let editing = self.note_focus || self.search_focus || self.slot_focus.is_some_and(|(_, f)| f);
                if editing {
                    self.input.push_key(ui_layer::Key::Home);
                } else {
                    self.input.back = true;
                }
                named = true;
            }
            WKey::Named(NamedKey::End) => {
                self.input.push_key(ui_layer::Key::End);
                named = true;
            }
            WKey::Named(NamedKey::F11) => {
                self.input.push_key(ui_layer::Key::F11);
                named = true;
            }
            WKey::Character(c) if ctrl => {
                match c.to_lowercase().as_str() {
                    "c" => self.input.push_key(ui_layer::Key::Copy),
                    "x" => self.input.push_key(ui_layer::Key::Cut),
                    "v" => self.input.push_key(ui_layer::Key::Paste),
                    "a" => self.input.push_key(ui_layer::Key::SelectAll),
                    _ => {}
                }
                named = true;
            }
            _ => {}
        }
        if !named && !ctrl && !self.mods.alt_key() {
            if let Some(t) = &event.text {
                self.input.push_text(t);
            }
        }
        self.redraw();
    }

    /// 按当前显示器刷新率更新动画帧间隔（60/90/120Hz 自适应，限制在 60~145Hz 之间）。
    fn refresh_frame_dur(&mut self) {
        let Some(w) = &self.window else { return };
        if let Some(m) = w.current_monitor() {
            if let Some(rate) = m.refresh_rate_millihertz() {
                if rate > 0 {
                    let ns = 1_000_000_000_000u64 / rate as u64;
                    let ns = ns.clamp(6_900_000, 16_667_000);
                    self.frame_dur = Duration::from_nanos(ns);
                }
            }
        }
    }

    fn paint(&mut self) {
        if self.gfx.is_none() {
            return;
        }
        let frame_at = Instant::now();
        self.time = self.now();
        self.input.time = self.time;
        if self.resize_t0.is_some_and(|t| t.elapsed().as_secs_f64() >= 0.12) {
            self.resize_t0 = None;
        }
        self.poll_library();
        self.ui_tick(self.time);

        let Some(mut gfx) = self.gfx.take() else { return };
        let mut input = std::mem::take(&mut self.input);
        let fonts = match &self.renderer {
            Some(r) => r.fonts.clone(),
            None => {
                self.gfx = Some(gfx);
                self.input = input;
                return;
            }
        };
        let ui_scale = self.settings.ui_scale.clamp(0.5, 3.0);
        let covers_before = self.covers.done_seq();
        {
            let mut ui = ui_layer::Ui::begin(
                &mut gfx.surface,
                &fonts,
                self.density,
                ui_scale,
                &mut input,
            );
            self.build_ui(&mut ui);
            ui.finish();
        }
        self.covers_seen = covers_before;
        self.input = input;
        self.gfx = Some(gfx);
        let ime = self.ime_want.take();
        self.set_ime(ime.is_some(), ime);

        if let Some(g) = &mut self.gfx {
            let (sw, sh) = g.surface.size();
            if !g
                .presenter
                .present(&g.surface, crate::platform::cpu::Rect::new(0, 0, sw, sh))
            {
                self.error = Some("上屏失败".to_string());
            }
        }
        if self.quit {
            return;
        }
        self.autosave();
        self.prefetch_pages();
        // 动画帧从「这一帧开始绘制」的时刻起拍 16.667ms：输入事件触发的首帧
        // （点按松手/按下拖动）之后不会因为 next_anim 过期而立刻补画一张几乎同
        // 时刻的重复帧，再空等一帧——那会在点按翻页起手处表现为一次掉帧/顿挫。
        if self.needs_frame() {
            let now = Instant::now();
            let mut next = frame_at + self.frame_dur;
            if next <= now {
                next = now + Duration::from_millis(2);
            }
            self.next_anim = next;
        }
        if self.capture.is_some() {
            // 离屏截图模式：画一帧存盘退出（调试 / 自测用）。
            let cap = self.capture.take().unwrap();
            if let Some(g) = &self.gfx {
                let (w, h) = g.surface.size();
                let _ = w;
                let _ = h;
                let data = g.surface.pixels();
                let mut out = Vec::with_capacity(data.len());
                for px in data.chunks_exact(4) {
                    let a = px[3] as u32;
                    let un = |c: u8| -> u8 {
                        if a == 0 {
                            0
                        } else {
                            ((c as u32 * 255 / a).min(255)) as u8
                        }
                    };
                    out.push(un(px[0]));
                    out.push(un(px[1]));
                    out.push(un(px[2]));
                    out.push(255);
                }
                if let Some(img) = image::RgbaImage::from_raw(
                    g.surface.size().0,
                    g.surface.size().1,
                    out,
                ) {
                    let _ = img.save(&cap);
                }
            }
            self.quit = true;
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        crate::debug_log("resumed enter");
        if self.gfx.is_none() {
            self.create_window(el);
        }
        self.refresh_frame_dur();
        if crate::platform::perm::has_storage_permission()
            && crate::paths::android_public_root().is_some()
        {
            crate::settings::ensure_user_layout();
        }
        if let Some(p) = self.pending_open.take() {
            self.open_path(&p);
        }
        self.redraw();
        crate::debug_log("resumed done");
    }

    fn suspended(&mut self, _el: &ActiveEventLoop) {
        crate::debug_log("suspended");
        self.persist();
        self.flush_deferred_saves();
        self.drop_gfx();
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if self.gfx.is_none() {
            return;
        }
        match event {
            WindowEvent::CloseRequested => {
                self.track_geometry();
                // 若全书统计刚好在最后几帧完成、还没来得及进下一帧 ui_tick 落盘，关闭窗口前补存一次。
                self.sync_pages_memo();
                self.persist();
                self.flush_deferred_saves();
                el.exit();
            }
            WindowEvent::Moved(_) => {
                self.track_geometry();
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                // 无边框切换 / 装饰变化时 Windows 可能补发 Resized 但客户区像素尺寸其实没变：
                // 这种事件只更新几何缓存，不重建 surface / swapchain，否则切开关会明显卡一下。
                self.track_geometry();
                let new_density = self.window.as_ref().map(|w| w.scale_factor() as f32).unwrap_or(self.density);
                let new_size = self.window.as_ref().map(|w| {
                    let sz = w.inner_size();
                    (sz.width.max(1), sz.height.max(1))
                });
                let size_changed = match (&self.gfx, new_size) {
                    (Some(g), Some(ns)) => g.surface.size() != ns,
                    _ => true,
                };
                let density_changed = (new_density - self.density).abs() > 1e-4;
                if size_changed {
                    self.resize_t0 = Some(Instant::now());
                    self.resize_surface();
                } else if density_changed {
                    self.density = new_density;
                }
                if size_changed || density_changed {
                    self.redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                self.paint();
                if self.quit {
                    self.persist();
                    self.flush_deferred_saves();
                    el.exit();
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                self.mods = m.state();
            }
            WindowEvent::CursorMoved { position, .. } => {
                #[cfg(not(target_os = "android"))]
                {
                    if self.touch_id.is_none() {
                        self.on_pointer_move(position.x as f32, position.y as f32);
                        // 编辑态按在书格上画圈：既不能拖拽也不会滚动，画面完全不变，
                        // 本次按住期间直接不请求重绘（彻底消除高回报率鼠标把 CPU 打满）。
                        let inert = self.shelf_ptr_inert && self.input.down && self.shelf_drag.is_none();
                        // 翻页动画 / 跟手拖动期间由 needs_frame 的稳定帧节拍统一驱动：
                        // 指针移动只更新最新位移，不再在每个 CursorMoved 里抢着 request_redraw，
                        // 避免定时帧与指针重绘两套节拍叠在一起造成 6ms/17ms 交替的抖动掉帧。
                        let page_anim = self.turn.is_some() || self.drag_turn.is_some();
                        // 高回报率鼠标（125~1000Hz）按住画圈时会灌入大量 CursorMoved，
                        // 每个事件都 request_redraw → 整帧重绘把 CPU 打满且松手后仍积压。
                        // 非翻页态按住拖动节流到 ~60Hz、普通悬停到 ~30Hz，状态位置照常更新。
                        let now = Instant::now();
                        let gap = if self.input.down { 16 } else { 33 };
                        if !inert && !page_anim && now.duration_since(self.last_ptr_redraw) >= Duration::from_millis(gap) {
                            self.last_ptr_redraw = now;
                            self.redraw();
                        }
                        let gap = if self.input.down { 8 } else { 33 };
                        if now.duration_since(self.last_ptr_redraw) >= Duration::from_millis(gap) {
                            self.last_ptr_redraw = now;
                            self.redraw();
                        }
                    }
                }
                let _ = position;
            }
            WindowEvent::MouseInput { state, button, .. } => {
                #[cfg(not(target_os = "android"))]
                {
                    if button == MouseButton::Left && self.touch_id.is_none() {
                        let (x, y) = self.input.pos;
                        // 无标题栏（仅桌面端）：窗口边缘/四角拖动缩放，顶栏中间空白区域可拖动移动窗口。
                        if state == ElementState::Pressed && self.settings.borderless {
                            if let Some(w) = self.window.clone() {
                                let s = (self.density * self.settings.ui_scale.clamp(0.5, 3.0)).max(0.1);
                                let sz = w.inner_size();
                                let (uw, uh) = (sz.width as f32 / s, sz.height as f32 / s);
                                let (px, py) = (x / s, y / s);
                                const EDGE: f32 = 3.0;
                                let (l, r) = (px <= EDGE, px >= uw - EDGE);
                                let (t, b) = (py <= EDGE, py >= uh - EDGE);
                                let dir = if t && l {
                                    Some(winit::window::ResizeDirection::NorthWest)
                                } else if t && r {
                                    Some(winit::window::ResizeDirection::NorthEast)
                                } else if b && l {
                                    Some(winit::window::ResizeDirection::SouthWest)
                                } else if b && r {
                                    Some(winit::window::ResizeDirection::SouthEast)
                                } else if t {
                                    Some(winit::window::ResizeDirection::North)
                                } else if b {
                                    Some(winit::window::ResizeDirection::South)
                                } else if l {
                                    Some(winit::window::ResizeDirection::West)
                                } else if r {
                                    Some(winit::window::ResizeDirection::East)
                                } else {
                                    None
                                };
                                if let Some(d) = dir {
                                    let _ = w.drag_resize_window(d);
                                    self.redraw();
                                    return;
                                }
                            }
                        }
                        match state {
                            ElementState::Pressed => {
                                // 无标题栏：按住左键 0.35s 不动后进入系统拖动窗口（长按拖动可移动窗口）
                                if self.settings.borderless {
                                    self.borderless_hold = Some((self.time, x, y));
                                }
                                self.on_press(x, y)
                            }
                            ElementState::Released => {
                                self.borderless_hold = None;
                                self.on_release(x, y)
                            }
                        }
                        self.redraw();
                    }
                    if button == MouseButton::Right && state == ElementState::Pressed && self.touch_id.is_none() {
                        let (x, y) = self.input.pos;
                        self.input.right_press(x, y);
                        self.redraw();
                    }
                }
                let _ = (state, button);
            }
            WindowEvent::Touch(t) => {
                // 只跟第一根手指；其它手指在抬起前忽略，避免多指把翻页拖乱。
                match t.phase {
                    TouchPhase::Started => {
                        if self.touch_id.is_none() {
                            self.touch_id = Some(t.id);
                            self.on_pointer_move(t.location.x as f32, t.location.y as f32);
                            self.on_press(t.location.x as f32, t.location.y as f32);
                        }
                    }
                    TouchPhase::Moved => {
                        if self.touch_id == Some(t.id) {
                            self.on_pointer_move(t.location.x as f32, t.location.y as f32);
                        }
                    }
                    TouchPhase::Ended => {
                        if self.touch_id == Some(t.id) {
                            self.touch_id = None;
                            self.on_release(t.location.x as f32, t.location.y as f32);
                        }
                    }
                    TouchPhase::Cancelled => {
                        if self.touch_id == Some(t.id) {
                            self.touch_id = None;
                            let now = self.now();
                            self.input.cancel(now);
                        }
                    }
                }
                self.redraw();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => -y * 48.0,
                    MouseScrollDelta::PixelDelta(p) => -(p.y as f32) / self.density.max(0.5),
                };
                let s = self.density * self.settings.ui_scale.clamp(0.5, 3.0);
                self.input.scroll(dy * s);
                self.redraw();
            }
            WindowEvent::KeyboardInput { event, .. } => {
                // IME 组合期（拼音/候选）的按键交给输入法：Enter/Escape/Backspace 等命名键
                // 若透传给 Edit，会在选词时误提交 / 误取消 / 误删已上屏文字。
                if self.input.preedit.is_empty() || self.mods.control_key() {
                    self.handle_key(event);
                }
            }
            WindowEvent::Ime(Ime::Preedit(s, _)) => {
                self.input.preedit = s;
                self.redraw();
            }
            WindowEvent::Ime(Ime::Commit(s)) => {
                self.input.preedit.clear();
                if !s.is_empty() {
                    self.input.push_text(&s);
                    self.redraw();
                }
            }
            WindowEvent::Ime(Ime::Disabled) => {
                self.input.preedit.clear();
            }
            WindowEvent::HoveredFile(_) => {
                self.drag_hover = true;
                self.redraw();
            }
            WindowEvent::HoveredFileCancelled => {
                self.drag_hover = false;
                self.redraw();
            }
            WindowEvent::DroppedFile(path) => {
                self.drag_hover = false;
                if let Some(book) = self.cover_target.clone() {
                    self.cover_target = None;
                    if crate::library::set_cover(&book, &path) {
                        self.covers.clear();
                        self.toast("封面已更换");
                    } else {
                        self.error = Some("这个文件不是可用的图片".to_string());
                    }
                    self.redraw();
                    return;
                }
                // 拖入 EPUB：在展开的文件夹页内就导入该文件夹并排最前，
                // 否则插到书架最前；已存在的书不重复导入，提示「已存在」。
                let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                let exists = self.lib.entries.iter().any(|e| e.path == path || e.path == canon);
                let folder = self.dropped_folder_at();
                if exists {
                    let name = canon
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "书籍".to_string());
                    self.toast_long(format!("已存在：{name}"));
                    self.redraw();
                    return;
                }
                match self.lib.add(&path, folder.as_deref()) {
                    Some(p) => {
                        let name = p
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| "书籍".to_string());
                        if let Some(f) = folder {
                            self.toast_long(format!("已加入文件夹「{f}」：{name}"));
                        } else {
                            self.toast_long(format!("已加入书架：{name}"));
                        }
                    }
                    None => {
                        self.error = Some("不是 EPUB 文件".to_string());
                    }
                }
                self.redraw();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        #[cfg(target_os = "android")]
        if !self.perm_asked && self.gfx.is_some() {
            self.perm_asked = true;
            let has = crate::platform::perm::has_storage_permission();
            crate::debug_log(&format!("auto permission check has={has}"));
            if !has {
                crate::platform::perm::request_storage_permission();
            } else if crate::paths::android_public_root().is_some() {
                crate::settings::ensure_user_layout();
            }
        }
        let mut wake: Option<Instant> = None;
        let mut wake_at = |t: Instant| {
            wake = Some(match wake {
                Some(cur) if cur <= t => cur,
                _ => t,
            });
        };
        // 首次进入改名/搜索输入框时 set_ime_allowed(true) 会同步加载系统输入法组件，
        // 实测阻塞 ~120ms，落在用户点名字的那一帧会明显「卡一下」。
        // 在启动后事件循环空闲期预热一次（开→关，不改 ime_on），把这 120ms 挪到无交互时。
        if !self.ime_prewarmed {
            self.ime_prewarmed = true;
            if let Some(w) = &self.window {
                w.set_ime_allowed(true);
                w.set_ime_allowed(false);
            }
        }
        if self.needs_frame() {
            let now = Instant::now();
            if now >= self.next_anim {
                self.next_anim = now + self.frame_dur;
                self.redraw();
            }
            el.set_control_flow(ControlFlow::WaitUntil(self.next_anim));
            return;
        }
        // 设置 / 阅读进度延迟落盘：交互停止约 0.35s 后合并写一次；连点开关、亮度 ±、拖滑条不再每下卡磁盘。
        if let Some(t) = self.settings_dirty_at {
            let rem = (t + 0.35) - self.now();
            if rem <= 0.004 {
                self.settings_dirty_at = None;
                self.settings.save();
            } else {
                wake_at(Instant::now() + Duration::from_secs_f64(rem.min(3600.0)));
            }
        }
        if let Some(t) = self.progress_dirty_at {
            let rem = (t + 0.25) - self.now();
            if rem <= 0.004 {
                self.progress_dirty_at = None;
                self.progress.flush();
            } else {
                wake_at(Instant::now() + Duration::from_secs_f64(rem.min(3600.0)));
            }
        }
        if let Some((_, _, t0)) = self.seek_from {
            // 进度 / 链接跳转的「章节·页码 + 返回」浮窗：不驱动重绘，只在 5 秒到期时唤醒一次把它收掉
            let elapsed = self.t0.elapsed().as_secs_f64();
            let rem = (t0 + crate::app::ui::reader::SEEK_BACK_SECS + 0.05) - elapsed;
            if rem <= 0.0 {
                self.seek_from = None;
                self.redraw();
                el.set_control_flow(ControlFlow::Wait);
                return;
            }
            wake_at(Instant::now() + Duration::from_secs_f64(rem.min(1.0)));
        }
        // 提示浮字（toast）：静止保持阶段不重绘，只在淡出开始时唤醒一次。
        if let Some((_, t)) = &self.toast {
            let now = self.now();
            let rem = (t + self.toast_dur - 0.35) - now;
            if rem <= 0.002 {
                self.redraw();
                el.set_control_flow(ControlFlow::Wait);
                return;
            }
            wake_at(Instant::now() + Duration::from_secs_f64(rem.min(3600.0)));
        }
        // 界面缩放缓应用防抖到期：只唤醒一次把最终 scale 落下去并补一帧。
        if self.ui_scale_pending.is_some() {
            let now = self.now();
            let rem = self.ui_scale_pending_at + 0.08 - now;
            if rem <= 0.004 {
                self.apply_pending_ui_scale();
                el.set_control_flow(ControlFlow::Wait);
                return;
            }
            wake_at(Instant::now() + Duration::from_secs_f64(rem));
        }
        // 笔记窗输入框光标闪烁：只在 0.55s 可见 / 0.45s 隐藏的相位翻转时补一帧，
        // 不持续 60fps 重绘。
        if self.note_focus && self.note_edit.is_some() {
            let now = self.now();
            let phase = (now - self.note_cursor_t).rem_euclid(1.0);
            let should_show = phase < 0.55;
            if should_show != self.note_cursor_shown {
                self.redraw();
                el.set_control_flow(ControlFlow::Wait);
                return;
            }
            let rem = if should_show { 0.55 - phase } else { 1.0 - phase };
            wake_at(Instant::now() + Duration::from_secs_f64(rem.max(0.002)));
        }
        // 放大视图底部工具条：不持续 60fps 重绘，只在 1 秒到期时唤醒一帧把它收起。
        if let Some(z) = &self.zoom {
            let now = self.now();
            if z.ui_until > now {
                wake_at(Instant::now() + Duration::from_secs_f64((z.ui_until - now).min(3600.0)));
            } else if z.bar_shown {
                self.redraw();
                el.set_control_flow(ControlFlow::Wait);
                return;
            }
        }
        // 冷启动书库扫描：后台完成后低频查看，收到就重绘一次（不再等鼠标事件才显示书架）。
        if self.lib_rx.is_some() {
            if self.poll_library() {
                self.redraw();
                el.set_control_flow(ControlFlow::Wait);
                return;
            }
            wake_at(Instant::now() + Duration::from_millis(60));
        }
        // 封面结果到货：限频 ~33ms 重绘一次；纯等待期间 16ms 低频轮询，不 60fps 空转。
        if self.covers_visible() {
            if self.covers.done_seq() != self.covers_seen {
                let now_i = Instant::now();
                let due = self
                    .cover_last_redraw
                    .map_or(true, |t| now_i.duration_since(t) >= Duration::from_millis(33));
                if due {
                    self.cover_last_redraw = Some(now_i);
                    self.redraw();
                    el.set_control_flow(ControlFlow::Wait);
                    return;
                }
                wake_at(now_i + Duration::from_millis(16));
            } else if self.covers_poll_pending() {
                wake_at(Instant::now() + Duration::from_millis(16));
            }
        }
        // 阅读中邻页预载：低频把后台画好的页收进内存缓存（无重绘），比等下一次点击再收更稳。
        // 动画期间不每 25ms 抢回事件循环做缓存搬运：动画由 redraw 定时器按 60Hz 驱动。
        if self.reading
            && self.turn.is_none()
            && self.drag_turn.is_none()
            && self.prefetcher.as_ref().is_some_and(|p| !p.queued.is_empty())
        {
            self.collect_prefetched();
            wake_at(Instant::now() + Duration::from_millis(25));
        }
        // 邻章后台预载 / 异步目录跳转：低频查看结果；拿到后只重绘一帧装进 Reader。
        if self.reading && (self.pending_jump.is_some() || !self.pre_pending.is_empty()) {
            if self.poll_chapter_preloads() {
                self.redraw();
                el.set_control_flow(ControlFlow::Wait);
                return;
            }
            wake_at(Instant::now() + Duration::from_millis(20));
        }
        match wake {
            Some(t) => el.set_control_flow(ControlFlow::WaitUntil(t)),
            None => el.set_control_flow(ControlFlow::Wait),
        }
    }
}

#[cfg(not(target_os = "android"))]
fn make_presenter(window: &Rc<Window>) -> Result<Box<dyn Presenter>, String> {
    Ok(Box::new(crate::platform::desktop::WindowPresenter::new(
        window.clone(),
    )?))
}

/// 窗口/任务栏图标：编译期嵌入的 256×256 PNG，运行时解成 RGBA 交给 winit。
#[cfg(not(target_os = "android"))]
fn window_icon() -> Option<Icon> {
    let bytes = include_bytes!("../../assets/icon_256.png");
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    Icon::from_rgba(img.into_raw(), w, h).ok()
}

#[cfg(target_os = "android")]
fn make_presenter(window: &Rc<Window>) -> Result<Box<dyn Presenter>, String> {
    use std::ffi::c_void;
    use std::ptr::NonNull;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let raw = window
        .window_handle()
        .map_err(|e| format!("窗口句柄不可用: {e}"))?
        .as_raw();
    let RawWindowHandle::AndroidNdk(h) = raw else {
        return Err("窗口句柄不是 AndroidNdk".to_string());
    };
    let ptr = NonNull::new(h.a_native_window.as_ptr() as *mut c_void)
        .ok_or_else(|| "ANativeWindow 指针为空".to_string())?;
    let mut ws = crate::platform::android::WindowSurface::new(ptr);
    let size = window.inner_size();
    ws.resize(size.width.max(1), size.height.max(1));
    Ok(Box::new(ws))
}

#[cfg(not(target_os = "android"))]
pub fn run(path: Option<PathBuf>) -> Result<(), Box<dyn std::error::Error>> {
    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = App::new();
    app.pending_open = path;
    event_loop.run_app(&mut app)?;
    Ok(())
}

#[cfg(target_os = "android")]
pub fn run(path: Option<PathBuf>) -> Result<(), Box<dyn std::error::Error>> {
    let _ = path;
    Err("Android 入口是 android_main，请走 app::run_android".into())
}

#[cfg(target_os = "android")]
pub fn run_android(
    android_app: winit::platform::android::activity::AndroidApp,
    path: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    use winit::platform::android::EventLoopBuilderExtAndroid;
    let event_loop = EventLoop::builder().with_android_app(android_app).build()?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = App::new();
    app.pending_open = path;
    event_loop.run_app(&mut app)?;
    Ok(())
}