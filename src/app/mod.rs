//! 应用外壳：winit 收事件 → CPUI 直接画进 CPU 帧缓冲 → [`Presenter`] 上屏。
//!
//! 去掉 egui 之后整条链路只剩「事件 → 状态 → 直接画像素」：
//! - 输入由 [`crate::ui::Input`] 统一维护（指针在物理像素，帧内换算 UI 点）；
//! - 每帧 [`crate::ui::Ui`] 直接往 [`CpuSurface`] 上画控件与页面；
//! - 上屏仍是桌面 softbuffer / 安卓 ANativeWindow，不依赖 GL/EGL。
//!
//! 界面代码在 `app::ui` 下按屏幕拆开：书架 / 阅读器 / 设置 / 导入 / 公共组件。

pub mod ui;

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::LogicalPosition;
#[cfg(not(target_os = "android"))]
use winit::dpi::LogicalSize;
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key as WKey, ModifiersState, NamedKey};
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
use crate::ui as cpui;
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
    /// 浮层尺寸（UI 点，与书格相同，不做放大动画）。
    pub w: f32,
    pub h: f32,
    /// 浮层当前左上角（UI 点）。
    pub x: f32,
    pub y: f32,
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
    pub pos: cpui::Pos,
    pub cell: crate::ui::Rect,
}

/// 高亮笔记编辑面板的会话状态。
#[derive(Clone, Debug)]
pub struct NoteEdit {
    pub ch: usize,
    pub a: usize,
    pub b: usize,
    /// 正在编辑已有高亮时的原区间（提交时会把旧区间删掉）。
    pub seed: Option<(usize, usize)>,
    pub text: cpui::Edit,
    pub color: [u8; 3],
    pub style: u8,
    pub scroll: f32,
    /// 由点中已有划线打开的编辑（区间可变，提交时把旧区间撤掉）；长按新划线为 false。
    pub carried: bool,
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
    /// 手指当前位置（UI 点）与卷角位置（是否下角），仿真卷页网格用。
    pub touch_x: f32,
    pub touch_y: f32,
    pub is_bottom: bool,
    pub neighbor: Option<Arc<Pic>>,
    pub neighbor_key: Option<u64>,
    pub release: Option<ReleaseAnim>,
}

#[derive(Clone, Copy, Debug)]
pub struct ReleaseAnim {
    pub t0: f64,
    pub from: f32,
    pub to: f32,
    pub commit: bool,
    pub dur: f64,
}

/// 点按 / 按键触发的整页翻页动画。
#[derive(Clone, Debug)]
pub struct TurnAnim {
    pub dir: i8,
    pub t0: f64,
    pub dur: f64,
    pub neighbor: Option<Arc<Pic>>,
    pub neighbor_key: Option<u64>,
}

pub struct App {
    pub gfx: Option<Gfx>,
    pub window: Option<Rc<Window>>,
    pub input: cpui::Input,
    pub time: f64,
    pub t0: Instant,
    pub density: f32,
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
    /// 无划线底图缓存：`(base_key, 图)`。切划线颜色/样式时只在这张底图上叠画划线，不必重排版整页文字。
    pub canvas_base: Option<(u64, Arc<Pic>)>,
    pub page_cache: Vec<(u64, Arc<Pic>)>,
    pub prefetcher: Option<PagePrefetcher>,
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
    pub show_search: bool,
    pub search_q: String,
    pub search_edit: cpui::Edit,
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
    pub slot_edit: Option<(usize, cpui::Edit)>,
    /// 排版槽位命名输入框的焦点：`(槽位, 是否聚焦)`。
    pub slot_focus: Option<(usize, bool)>,
    /// 底部设置面板内容区的滚动量。
    pub panel_scroll: f32,
    /// 笔记编辑框是否持有输入法焦点。
    pub note_focus: bool,
    /// 进度条拖动中的预览进度 (0..=1)。
    pub seek_drag: Option<f32>,
    /// 拖动进度条跳转前的位置 (章, 页, 时间)，用于松手后的「返回」浮窗。
    pub seek_from: Option<(usize, usize, f64)>,
    /// 面板底部分页标签的切换动画起点（旧页 → 新页，已简化为直接切换）。
    pub panel_prev: usize,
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
    pub menu: Option<cpui::Pos>,
    pub note_pos: Option<cpui::Pos>,
    /// 划线笔记浮窗被拖动后的自定义位置 (左上角 UI 坐标)；None 时按选区自动定位。
    pub note_win: Option<(f32, f32)>,
    pub note_peek: Option<(usize, usize, String, cpui::Pos)>,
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
    pub aside: Option<(String, f64)>,
    pub zoom: Option<(Arc<Pic>, f64)>,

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
    /// 主书架编辑态选中的文件夹（与 `shelf_sel` 互斥：选中文件夹时清空书选择）。
    pub shelf_folder_sel: Option<String>,
    pub shelf_press: Option<ShelfPress>,
    /// 长按后拿起拖拽中的书格 / 文件夹（None = 没在拖）。
    pub shelf_drag: Option<ShelfDrag>,
    /// 长按进入编辑态 / 拖拽落位的那次按压：抬指不算点击。
    pub shelf_lp_done: bool,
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
    pub folder_rename: Option<(String, cpui::Edit)>,
    pub folder_rename_focus: bool,
    /// 文件夹页底图快照（压暗的静态书架背景），避免每帧重画整排封面。
    pub folder_bg: Option<(String, u32, u32, Arc<Pic>)>,
    /// 文件夹页正常状态的整帧快照（改名输入时贴它，封面不消失且打字不重画封面）
    pub folder_frame: Option<(String, u32, u32, Arc<Pic>)>,
    /// 拖拽挤出位置动画：每个顶层/文件夹内条目当前与目标槽位（相对内容原点 x,y）。
    pub drag_slots: Vec<(f32, f32, f32, f32)>,
    pub my_scroll: f32,
    pub covers: HashMap<String, (u32, Option<Arc<Pic>>)>,
    pub view: View,
    pub view_scroll: f32,
    pub del_file: bool,
    pub sort_scroll: f32,
    pub import: Option<ImportUi>,
    pub backups: Option<Vec<(String, PathBuf)>>,
    pub backups_scroll: f32,
    pub cover_target: Option<PathBuf>,
    /// 书籍详情浮窗（iReader BookDetailFrameLayout）：多选时可按顺序左右滑切换的书单 / 当前下标 / 拖动状态。
    pub detail_list: Vec<PathBuf>,
    pub detail_idx: usize,
    pub detail_swipe_on: bool,
    pub detail_swipe_dx: f32,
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
    pub ime_want: Option<cpui::Pos>,
    pub drag_hover: bool,
    pub mods: ModifiersState,
    pub touch_id: Option<u64>,
    pub capture: Option<PathBuf>,
    pub next_anim: Instant,
}

impl App {
    pub fn new() -> App {
        let db = crate::platform::font_db();
        crate::mem_stage("系统字体库");
        let db = Arc::new(db);
        let settings = Settings::load();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let lib = Library::scan();
            let _ = tx.send(lib.clone());
            let empty = crate::settings::covers_dir()
                .read_dir()
                .map(|d| d.count() == 0)
                .unwrap_or(false);
            if empty && !lib.entries.is_empty() {
                let mut changed = false;
                for e in &lib.entries {
                    if crate::library::ensure_cover(&e.path) {
                        changed = true;
                    }
                }
                if changed {
                    let _ = tx.send(Library::scan());
                }
            }
        });
        let fonts_list = ui::font_families(&db);
        let settings_page = settings.panel_page.min(3) as usize;
        App {
            gfx: None,
            window: None,
            input: cpui::Input::default(),
            time: 0.0,
            t0: Instant::now(),
            density: 1.0,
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
            canvas_base: None,
            page_cache: Vec::new(),
            prefetcher: None,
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
            show_search: false,
            search_q: String::new(),
            search_edit: cpui::Edit::default(),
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
            seek_drag: None,
            seek_from: None,
            panel_prev: 0,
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
            shelf_folder_sel: None,
            shelf_press: None,
            shelf_drag: None,
            shelf_lp_done: false,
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
            folder_frame: None,
            drag_slots: Vec::new(),
            my_scroll: 0.0,
            covers: HashMap::new(),
            view: View::Shelf,
            view_scroll: 0.0,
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
            detail_t0: 0.0,
            detail_bg: None,
            detail_meta: HashMap::new(),
            move_back_folder: None,
            pending_open: None,
            quit: false,
            perm_asked: false,
            ime_on: false,
            ime_want: None,
            drag_hover: false,
            mods: ModifiersState::empty(),
            touch_id: None,
            capture: None,
            next_anim: Instant::now(),
        }
    }

    pub fn now(&self) -> f64 {
        self.t0.elapsed().as_secs_f64()
    }

    pub fn redraw(&self) {
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    /// 输入框聚焦状态同步给系统输入法（安卓软键盘 / 桌面 IME）。
    pub fn set_ime(&mut self, focused: bool, at: Option<cpui::Pos>) {
        let Some(w) = &self.window else { return };
        if focused != self.ime_on {
            w.set_ime_allowed(focused);
            self.ime_on = focused;
        }
        if focused {
            if let Some(p) = at {
                let s = self.density * self.settings.ui_scale.clamp(0.5, 3.0);
                w.set_ime_cursor_area(
                    LogicalPosition::new((p.x * s) as f64, (p.y * s) as f64),
                    LogicalSize::new(4.0, 24.0 * s as f64),
                );
            }
        }
    }

    /// 桌面端窗口外观：`borderless` 打开时去掉系统标题栏，但保留 `WS_THICKFRAME`
    /// 细边框；切换前后**客户区（正在显示的页面）的屏幕位置与宽高严格不变**，
    /// 只让窗口外框随标题栏有无自然伸缩，避免阅读页重排/改变大小。
    pub fn apply_window_border(&self) {
        let Some(w) = &self.window else { return };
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
        #[cfg(not(target_os = "android"))]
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
            attrs
        };
        let window = match el.create_window(attrs) {
            Ok(w) => Rc::new(w),
            Err(e) => {
                self.error = Some(format!("无法创建窗口: {e}"));
                return;
            }
        };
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
    }

    pub fn apply_top(&self) {
        if let Some(w) = &self.window {
            w.set_window_level(if self.settings.top {
                WindowLevel::AlwaysOnTop
            } else {
                WindowLevel::Normal
            });
        }
    }

    fn track_geometry(&mut self) {
        #[cfg(not(target_os = "android"))]
        if let Some(w) = &self.window {
            if let Ok(pos) = w.outer_position() {
                let size = w.inner_size();
                let s = w.scale_factor();
                self.settings.win = Some([
                    (pos.x as f64 / s).round() as i32,
                    (pos.y as f64 / s).round() as i32,
                    (size.width as f64 / s).round() as i32,
                    (size.height as f64 / s).round() as i32,
                ]);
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
    }

    /// 进入阅读：打开 EPUB、恢复进度、排版。
    pub fn open_path(&mut self, path: &Path) {
        crate::mem_stage("open_path 入口");
        if self.lib_rx.is_some() {
            self.lib_rx = None;
            self.lib = Library::scan();
        }
        let path = if path.starts_with(books_dir()) {
            path.to_path_buf()
        } else {
            match self.lib.add(path) {
                Some(p) => p,
                None => {
                    self.error = Some("不是 EPUB 文件".to_string());
                    return;
                }
            }
        };
        let book = match Book::open(&path) {
            Ok(b) => b,
            Err(e) => {
                self.error = Some(format!("打开失败: {e}"));
                return;
            }
        };
        crate::mem_stage("Book::open");
        let renderer = match &mut self.renderer {
            Some(r) => r,
            None => return,
        };
        let styles = renderer.build_styles(self.settings.size);
        // 排版坐标 = 物理像素 / density（base dp），正文大小不随界面缩放变化。
        let (w, h) = match (&self.gfx, &self.window) {
            (Some(g), Some(win)) => {
                let _ = win;
                let (sw, sh) = g.surface.size();
                (
                    sw as f32 / self.density.max(0.5),
                    sh as f32 / self.density.max(0.5),
                )
            }
            _ => (480.0, 800.0),
        };
        let id = book.id.clone();
        self.cur_key = if id.is_empty() {
            path.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default()
        } else {
            id.clone()
        };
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
        reader.relayout(Some(resume.1));
        reader.snap_to_page();
        // 上次统计过的全书页数缓存：排版签名一致就直接恢复（不重排整本）
        let pages_sig = reader.pages_cache_sig();
        if let Some(counts) = self.pages_memo.get(&self.cur_key, &pages_sig) {
            let counts = counts.to_vec();
            reader.restore_pages(&pages_sig, &counts);
        }
        self.reader = Some(reader);
        self.reading = true;
        self.canvas_key = None;
        self.canvas_missing = None;
        self.canvas = None;
        self.canvas_base = None;
        self.page_cache.clear();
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
        self.lib.touch_open(&path);
        self.settings.save();
        self.redraw();
    }

    /// 返回书架：保存进度并关闭阅读器。
    pub fn close_book(&mut self) {
        self.persist();
        self.reader = None;
        self.reading = false;
        self.canvas = None;
        self.canvas_base = None;
        self.canvas_key = None;
        self.page_cache.clear();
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
        self.shelf_folder_sel = None;
        self.folder_scroll = 0.0;
        self.folder_over = 0.0;
        self.folder_over_from = 0.0;
        self.folder_over_anim = false;
        self.folder_edit = false;
        self.folder_rename = None;
        self.folder_rename_focus = false;
        self.folder_bg = None;
        self.folder_frame = None;
        // 退回主书架后留 0.38s 抖动保护，避免返回手势/连点立刻误触书籍或文件夹。
        self.shelf_tap_guard = self.time + 0.38;
        self.lib = Library::scan();
    }

    /// 保存当前阅读进度 / 设置。
    pub fn persist(&mut self) {
        if let (Some(r), Some(_)) = (&mut self.reader, &self.gfx) {
            let id = self.cur_key.clone();
            let ch = r.chapter;
            let off = r.top_offset();
            let pct = r.book_percent();
            self.progress.set(&id, ch, off, pct);
            let path = r.book.path.clone();
            self.lib.touch_open(&path);
        }
        self.settings.save();
    }

    pub fn autosave(&mut self) {
        if self.last_save.elapsed() >= Duration::from_secs(8) {
            self.last_save = Instant::now();
            self.persist();
        }
    }

    pub fn poll_library(&mut self) {
        if let Some(rx) = &self.lib_rx {
            if let Ok(lib) = rx.try_recv() {
                if self.reading {
                    self.lib = lib;
                    self.lib_rx = None;
                    return;
                }
                if let (Some(r), Some(e)) = (
                    &mut self.reader,
                    None::<&crate::library::Entry>,
                ) {
                    let _ = (r, e);
                }
                let same = self.lib.entries.len() == lib.entries.len();
                self.lib = lib;
                let _ = same;
                // 单次发送后线程结束；再收一次就断开。
                if self.lib_rx.as_ref().is_some_and(|rx| rx.try_recv().is_err()) {
                    // 保留 rx：可能还有第二轮（封面补全）消息。
                }
            }
        }
    }

    /// 渲染或调整排版后再让当前页重画。
    pub fn invalidate_canvas(&mut self) {
        self.canvas_key = None;
        self.canvas_missing = None;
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
        self.prefetch_slots.clear();
        self.prefetch_view = None;
        self.prefetch_fail.clear();
        self.page_cache.clear();
        self.invalidate_canvas();
        if let Some(r) = &mut self.reader {
            r.clear_preload();
        }
    }

    /// 写剪贴板：安卓走 JNI 写系统剪贴板，其他平台记在应用内（单机兜底）。
    pub fn clip_set(&mut self, text: &str) {
        self.clipboard = Some(text.to_string());
        #[cfg(target_os = "android")]
        {
            crate::platform::clip::set_text(text);
        }
    }

    pub fn clip_get(&mut self) -> Option<String> {
        #[cfg(target_os = "android")]
        {
            if let Some(t) = crate::platform::clip::get_text() {
                if !t.is_empty() {
                    return Some(t);
                }
            }
        }
        self.clipboard.clone()
    }

    pub fn toast(&mut self, msg: impl Into<String>) {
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
                self.input.push_key(cpui::Key::Escape);
                self.input.back = true;
                named = true;
            }
            WKey::Named(NamedKey::BrowserBack) => {
                self.input.back = true;
                named = true;
            }
            WKey::Named(NamedKey::Enter) => {
                self.input.push_key(cpui::Key::Enter);
                named = true;
            }
            WKey::Named(NamedKey::Backspace) => {
                self.input.push_key(cpui::Key::Backspace);
                named = true;
            }
            WKey::Named(NamedKey::Delete) => {
                self.input.push_key(cpui::Key::Delete);
                named = true;
            }
            WKey::Named(NamedKey::ArrowLeft) => {
                self.input.push_key(cpui::Key::Left);
                named = true;
            }
            WKey::Named(NamedKey::ArrowRight) => {
                self.input.push_key(cpui::Key::Right);
                named = true;
            }
            WKey::Named(NamedKey::ArrowUp) => {
                self.input.push_key(cpui::Key::Up);
                named = true;
            }
            WKey::Named(NamedKey::ArrowDown) => {
                self.input.push_key(cpui::Key::Down);
                named = true;
            }
            WKey::Named(NamedKey::Tab) => {
                self.input.push_key(cpui::Key::Tab);
                named = true;
            }
            WKey::Named(NamedKey::Home) => {
                // 没有输入框聚焦时，Home 键当「返回」用（安卓遥控 / 键盘 Home）；编辑文字时仍是行首。
                let editing = self.note_focus || self.search_focus || self.slot_focus.is_some_and(|(_, f)| f);
                if editing {
                    self.input.push_key(cpui::Key::Home);
                } else {
                    self.input.back = true;
                }
                named = true;
            }
            WKey::Named(NamedKey::End) => {
                self.input.push_key(cpui::Key::End);
                named = true;
            }
            WKey::Named(NamedKey::F11) => {
                self.input.push_key(cpui::Key::F11);
                named = true;
            }
            WKey::Character(c) if ctrl => {
                match c.to_lowercase().as_str() {
                    "c" => self.input.push_key(cpui::Key::Copy),
                    "x" => self.input.push_key(cpui::Key::Cut),
                    "v" => self.input.push_key(cpui::Key::Paste),
                    "a" => self.input.push_key(cpui::Key::SelectAll),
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

    fn paint(&mut self) {
        if self.gfx.is_none() {
            return;
        }
        self.time = self.now();
        self.input.time = self.time;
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
        {
            let mut ui = cpui::Ui::begin(
                &mut gfx.surface,
                &fonts,
                self.density,
                ui_scale,
                &mut input,
            );
            self.build_ui(&mut ui);
            ui.finish();
        }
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
        self.drop_gfx();
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if self.gfx.is_none() {
            return;
        }
        match event {
            WindowEvent::CloseRequested => {
                self.track_geometry();
                self.persist();
                el.exit();
            }
            WindowEvent::Moved(_) => {
                self.track_geometry();
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.track_geometry();
                self.resize_surface();
                self.redraw();
            }
            WindowEvent::RedrawRequested => {
                self.paint();
                if self.quit {
                    self.persist();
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
                        self.redraw();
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
                                const EDGE: f32 = 6.0;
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
                self.handle_key(event);
            }
            WindowEvent::Ime(Ime::Commit(s)) => {
                if !s.is_empty() {
                    self.input.push_text(&s);
                    self.redraw();
                }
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
                self.open_path(&path);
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
        if self.needs_frame() {
            let now = Instant::now();
            if now >= self.next_anim {
                self.next_anim = now + Duration::from_millis(15);
                self.redraw();
            }
            el.set_control_flow(ControlFlow::WaitUntil(self.next_anim));
        } else if let Some((_, _, t0)) = self.seek_from {
            // 进度 / 链接跳转的「章节·页码 + 返回」浮窗：不驱动重绘，只在 5 秒到期时唤醒一次把它收掉
            let elapsed = self.t0.elapsed().as_secs_f64();
            let rem = (t0 + crate::app::ui::reader::SEEK_BACK_SECS + 0.05) - elapsed;
            if rem <= 0.0 {
                self.seek_from = None;
                self.redraw();
                el.set_control_flow(ControlFlow::Wait);
            } else {
                el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + Duration::from_secs_f64(rem.min(1.0))));
            }
        } else {
            el.set_control_flow(ControlFlow::Wait);
        }
    }
}

#[cfg(not(target_os = "android"))]
fn make_presenter(window: &Rc<Window>) -> Result<Box<dyn Presenter>, String> {
    Ok(Box::new(crate::platform::desktop::WindowPresenter::new(
        window.clone(),
    )?))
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