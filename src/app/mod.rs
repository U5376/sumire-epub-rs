//! 桌面外壳：winit + glutin + egui_glow，阅读区画布由 tiny-skia 合成。

pub mod ui;

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui_glow::glow;
use glutin::config::ConfigTemplateBuilder;
use glutin::context::{
    ContextAttributesBuilder, NotCurrentGlContext, PossiblyCurrentContext,
};
use glutin::display::{Display, GetGlDisplay, GlDisplay};
use glutin::surface::{GlSurface, Surface, SurfaceAttributesBuilder, SwapInterval, WindowSurface};
use glutin_winit::DisplayBuilder;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize};
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::raw_window_handle::HasWindowHandle;
use winit::window::{Window, WindowId};

use crate::epub::Book;
use crate::library::Library;
use crate::reader::Reader;
use crate::render::{glyph, Renderer};
use crate::settings::{books_dir, Bookmarks, Highlights, Progress, Settings};

pub struct Gfx {
    pub window: Window,
    pub gl: Arc<glow::Context>,
    pub context: PossiblyCurrentContext,
    pub surface: Surface<WindowSurface>,
    pub _display: Display,
}

pub struct App {
    pub gfx: Option<Gfx>,
    pub ctx: egui::Context,
    pub state: Option<egui_winit::State>,
    pub painter: Option<egui_glow::Painter>,
    pub settings: Settings,
    pub lib: Library,
    pub progress: Progress,
    pub marks: Bookmarks,
    pub notes: Highlights,
    pub note_edit: Option<ui::NoteEdit>,
    pub note_pos: Option<egui::Pos2>,
    /// 划线笔记的只读浮窗：(起点, 终点, 附注正文, 屏幕位置)。
    /// 点划线尾端的胶囊打开它，只看不编辑；点划线本身才打开编辑浮窗。
    pub note_peek: Option<(usize, usize, String, egui::Pos2)>,
    /// 笔记浮窗实际占的屏幕矩形：手柄命中范围放大到 26 点后会和浮窗边缘重叠，
    /// 按在浮窗上不该误判成「抓手柄」。
    pub note_rect: Option<egui::Rect>,
    /// 弹注正文浮窗：(正文, 屏幕位置)。
    pub aside_pop: Option<(String, egui::Pos2)>,
    /// 正在拖动的选区手柄（起点 / 终点）。
    pub sel_handle: Option<ui::SelHandle>,
    /// 拖手柄时另一端的固定偏移（跨过另一端后仍保持不变）。
    pub sel_fixed: Option<usize>,
    /// 界面大小滑条是否正在拖动：拖动期间不应用缩放，避免整屏闪烁。
    pub ui_scale_dragging: bool,
    /// 本次按压是否已由长按接管（松手时不再当作点击处理）。
    pub long_sel: bool,
    /// 本次按压锁定的手势方向：1 = 横向翻页，-1 = 竖向拖动，None = 还没定。
    /// 一次按压只认一个轴，斜着划时两个方向都不触发，避免横向翻页顺手弹一下。
    pub drag_axis: Option<i8>,
    /// 笔记浮窗刚因点击空白处关闭：同帧的这次点击不再当作翻页手势。
    pub note_closed: bool,
    pub cur_key: String,
    pub reader: Option<Reader>,
    pub renderer: Option<Renderer>,
    pub canvas: Option<egui::TextureHandle>,
    pub canvas_key: Option<u64>,
    /// 画布缺图标记：`Some(插图交付代数)` 表示当前这张画布是「先画正文、图还空着」
    /// 的版本。后台把图解好后代数会变，画布据此重画一次补上图；
    /// 这种缺图画布也不会存进预载缓存，免得翻回来看到永久空洞。
    pub canvas_missing: Option<u64>,
    /// 邻页预渲染缓存：(画布键, 纹理)，按先进先出淘汰。
    /// 空闲时先把邻页 / 邻章渲染好，翻页起手与落位直接复用，动画不会掉帧。
    /// 用动态表而不是固定槽位：快速连翻时页面会在槽位间错位，固定槽只能存 8 页，
    /// 多翻几页就把刚预载好的页挤掉，翻回去又得重画。
    pub page_cache: Vec<(u64, egui::TextureHandle)>,
    /// 预载时因插图还在后台解码而没画成的页（画布键）：等图落地再重画，
    /// 否则每帧都会把同一页的正文重排一遍，白烧 CPU。
    pub prefetch_wait: Vec<u64>,
    /// 上一次预载渲染的时间戳：手势进行中限速，避免和拖动抢帧。
    pub prefetch_last: f64,
    /// 上次看到的插图交付代数：变了就清空缺图等待表，让缺图页重画。
    pub prefetch_gen: u64,
    /// 最近一次翻页方向：1 = 往后翻（页号增大），-1 = 往前翻。
    /// 插图预载窗口按它偏置——往回翻时把前面更远的页也排进解码队列，
    /// 否则「从第 11 页往回滚到开头的彩图」永远是在彩图进了 5 页窗口之后
    /// 才开始解码，翻到那儿只能现场等图。
    pub nav_dir: i8,
    /// 邻页预载工作线程：整页绘制搬到这里，UI 线程只下发任务、收成品。
    pub prefetcher: Option<crate::render::prefetch::PagePrefetcher>,
    /// 已下发任务对应的画布键：成品回来时按它落进 `page_cache`。
    pub prefetch_slots: Vec<u64>,
    /// 下发任务用的视图快照（按章缓存，避免每帧克隆整章正文）。
    pub prefetch_view: Option<(usize, std::sync::Arc<crate::text::ReaderView>)>,
    /// 预载线程画失败的页：不再重复下发，交给 UI 线程现场绘制兜底。
    pub prefetch_fail: Vec<u64>,
    /// 排版参数正在被拖动改动（还没停手）：这期间 UI 线程既不重排也不重画，
    /// 只在停手后用后台线程画出的新页替换画布。整页同步绘制实测 60ms 以上，
    /// 每帧都做一遍的话滑条拖动会卡成幻灯片。
    pub typo_dirty: bool,
    /// 排版参数已变、还没真正应用：拖滑条时每帧都会改字号，
    /// 重建样式 2.7ms + 重排 0.5ms 全在 UI 线程上，逐帧做同样吃掉手感。
    /// 拖动期间只记账，停手 `TYPO_SETTLE` 之后一次性应用。
    pub typo_pending: bool,
    /// 最近一次排版参数改动的时间戳（「停手」判定用）。
    pub typo_at: f64,
    pub canvas_rect: Option<egui::Rect>,
    pub sidebar: bool,
    pub drag_hover: bool,
    pub menu: Option<egui::Pos2>,
    pub covers: std::collections::HashMap<String, Option<egui::TextureHandle>>,
    /// 主题色卡缩略图纹理（下标 0..16 为日间主题，16.. 为夜间主题）。
    pub theme_tex: Vec<Option<egui::TextureHandle>>,
    pub shelf_recent: bool,
    pub shelf_folder: Option<String>,
    pub fonts_list: Vec<String>,
    pub lib_rx: Option<Receiver<Library>>,
    pub last_save: Instant,
    pub bars_hidden: bool,
    pub show_settings: bool,
    /// 阅读设置面板（底部横向分页：亮度/字号/主题/字体 + 翻页动画）。
    pub show_panel: bool,
    /// 设置面板当前页（0 / 1 / 2）。
    pub panel_page: usize,
    /// 「自定义排版」弹窗是否打开：细项滑条都关在这个弹窗里，
    /// 面板上只留预设按钮，翻页起手不会蹭到滑条。
    pub show_typo_custom: bool,
    pub show_search: bool,
    pub search_q: String,
    pub search_hits: Vec<(usize, usize)>,
    pub search_idx: usize,
    pub search_ch: Option<usize>,
    pub search_dirty: bool,
    pub error: Option<String>,
    /// 轻提示浮窗：(提示文字, 起始时间)。到时自动淡出，不打断阅读。
    pub toast: Option<(String, f64)>,
    pub pending_open: Option<PathBuf>,
    pub font_db: Arc<fontdb::Database>,
    pub quit: bool,
    pub toc_tab: u8,
    pub zoom: Option<ui::Zoom>,
    pub zoom_press: Option<(String, f64)>,
    pub drag_last: Option<(f32, f32)>,
    /// 翻页滑入动画：(起始水平偏移, 起始时间)。
    pub anim: Option<(f32, f64)>,
    /// 仿真翻页的实时状态（拖动跟手，松手后判定完成或回弹）。
    pub flip: Option<ui::Flip>,
    /// 设置面板当前的水平位移（逻辑像素，向左为负）：拖动时跟手，松手后补完。
    pub panel_off: f32,
    /// 设置面板切页补完动画：(起始位移, 目标位移, 起始时间, 落定页下标)。
    /// 落定页单独带着走，而不是「按位移方向加减一页」：底部标签允许隔页直选，
    /// 位移只能表示方向，表示不了跨了几页。
    pub panel_anim: Option<(f32, f32, f64, usize)>,
    /// 进度条正在拖动时的预览进度（0..1）：拖动中只画滑钮与浮窗，松手才真正跳页，
    /// 否则每帧都要重新排版目标章，拖动会卡成一跳一跳。
    pub seek_drag: Option<f32>,
    /// 进度条跳转前的位置：(章号, 章内页号, 跳转时刻)。
    /// 跳转后浮窗保留几秒并带一个返回按钮，点它回到跳转前的位置。
    pub seek_from: Option<(usize, usize, f64)>,
    /// 返回书架动画的起始时间（画布下滑淡出后关书）。
    pub exit_anim: Option<f64>,
    /// 书签手势提示动画：(是否添加, 起始时间)。
    pub mark_anim: Option<(bool, f64)>,
    /// 竖向拖拽的橡皮筋位移（画布跟随手指的原始位移，绘制时再做阻尼）。
    pub v_drag: Option<f32>,
    /// 竖向拖拽松手后的回弹：(起始位移, 起始时间)。
    pub v_anim: Option<(f32, f64)>,
    /// 返回书架动画的起始位移（从上一次的橡皮筋位移接续下滑，避免跳变）。
    pub exit_from: f32,
    /// 侧边栏抽屉动画进度与起点。
    pub drawer: f32,
    pub drawer_from: f32,
    pub drawer_goal: f32,
    pub drawer_t0: f64,
    /// 书架长按菜单：(条目下标, 弹出位置)。
    pub shelf_menu: Option<(usize, egui::Pos2)>,
    /// 书架长按计时：(按下的条目下标, 按下时刻)。
    pub shelf_press: Option<(usize, f64)>,
    /// 书架拖动排序中的条目下标。
    pub shelf_drag: Option<usize>,
    /// 书架每格的屏幕矩形：(条目下标, 矩形)。用于拖动落点判定。
    pub shelf_rects: Vec<(usize, egui::Rect)>,
    /// 书架重排滑动动画：条目 id → (旧位置, 起始时间)。
    pub shelf_anim: std::collections::HashMap<String, (egui::Pos2, f64)>,
    /// 正在查看详情的书。
    pub shelf_info: Option<PathBuf>,
    /// 等待拖入图片替换封面的书。
    pub cover_target: Option<PathBuf>,
    /// 内存诊断开关（`SUMIRE_MEM=1`）：每 2 秒打印一次各缓存占用。
    pub mem_diag: bool,
}

impl App {
    pub fn new() -> App {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        crate::mem_stage("系统字体库");
        let db = Arc::new(db);
        let settings = Settings::load();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(Library::scan());
        });
        let ctx = egui::Context::default();
        let ui_pref = if settings.font.is_empty() {
            None
        } else {
            Some(settings.font.clone())
        };
        ui::install_fonts(&ctx, &db, ui_pref.as_deref());
        crate::mem_stage("UI 字体");
        let fonts_list = ui::font_families(&db);
        // 设置面板落在上次关掉时那一页：面板页序号是持久化字段。
        let settings_page = settings.panel_page.min(2) as usize;
        App {
            gfx: None,
            ctx,
            state: None,
            painter: None,
            settings,
            mem_diag: std::env::var_os("SUMIRE_MEM").is_some(),
            lib: Library::default(),
            progress: Progress::load(),
            marks: Bookmarks::load(),
            notes: Highlights::load(),
            note_edit: None,
            note_pos: None,
            note_peek: None,
            note_rect: None,
            aside_pop: None,
            sel_handle: None,
            sel_fixed: None,
            ui_scale_dragging: false,
            long_sel: false,
            drag_axis: None,
            note_closed: false,
            cur_key: String::new(),
            reader: None,
            renderer: None,
            canvas: None,
            canvas_key: None,
            canvas_missing: None,
            page_cache: Vec::new(),
            prefetch_wait: Vec::new(),
            prefetch_last: 0.0,
            prefetch_gen: 0,
            nav_dir: 1,
            prefetcher: None,
            prefetch_slots: Vec::new(),
            prefetch_view: None,
            prefetch_fail: Vec::new(),
            typo_dirty: false,
            typo_pending: false,
            typo_at: 0.0,
            canvas_rect: None,
            sidebar: false,
            drag_hover: false,
            menu: None,
            covers: std::collections::HashMap::new(),
            theme_tex: Vec::new(),
            shelf_recent: false,
            shelf_folder: None,
            fonts_list,
            lib_rx: Some(rx),
            last_save: Instant::now(),
            bars_hidden: false,
            show_settings: false,
            show_panel: false,
            panel_page: settings_page,
            show_typo_custom: false,
            show_search: false,
            search_q: String::new(),
            search_hits: Vec::new(),
            search_idx: 0,
            search_ch: None,
            search_dirty: false,
            error: None,
            toast: None,
            pending_open: None,
            font_db: db,
            quit: false,
            toc_tab: 0,
            zoom: None,
            zoom_press: None,
            drag_last: None,
            anim: None,
            flip: None,
            panel_off: 0.0,
            panel_anim: None,
            seek_drag: None,
            seek_from: None,
            exit_anim: None,
            mark_anim: None,
            v_drag: None,
            v_anim: None,
            exit_from: 0.0,
            drawer: 0.0,
            drawer_from: 0.0,
            drawer_goal: 0.0,
            drawer_t0: 0.0,
            shelf_menu: None,
            shelf_press: None,
            shelf_drag: None,
            shelf_rects: Vec::new(),
            shelf_anim: std::collections::HashMap::new(),
            shelf_info: None,
            cover_target: None,
        }
    }

    fn apply_top(&self) {
        if let Some(g) = &self.gfx {
            let level = if self.settings.top {
                winit::window::WindowLevel::AlwaysOnTop
            } else {
                winit::window::WindowLevel::Normal
            };
            g.window.set_window_level(level);
        }
    }

    fn poll_library(&mut self) {
        if let Some(rx) = &self.lib_rx {
            if let Ok(lib) = rx.try_recv() {
                self.lib = lib;
                self.lib_rx = None;
                crate::mem_stage("书架就绪");
                self.redraw();
            }
        }
    }

    fn autosave(&mut self) {
        if self.reader.is_none() {
            return;
        }
        let now = Instant::now();
        if now.duration_since(self.last_save) < Duration::from_secs(2) {
            return;
        }
        let changed = match &self.reader {
            Some(r) => {
                let id = r.book.id.clone();
                let ch = r.chapter;
                let off = r
                    .layout
                    .lines
                    .get(r.layout.line_index_at_y(r.scroll + 14.0).unwrap_or(0))
                    .map(|l| l.start)
                    .unwrap_or(0);
                match self.progress.get(&id) {
                    Some((c0, o0)) => c0 != ch || o0 != off,
                    None => true,
                }
            }
            None => false,
        };
        if changed {
            self.last_save = now;
            self.persist();
        }
    }

    /// 记录窗口位置与大小（逻辑像素），退出时随设置一起落盘。
    fn track_geometry(&mut self) {
        let gfx = match &self.gfx {
            Some(g) => g,
            None => return,
        };
        if gfx.window.is_minimized().unwrap_or(false) {
            return;
        }
        let size = gfx.window.inner_size();
        if size.width < 200 || size.height < 150 {
            return;
        }
        let scale = gfx.window.scale_factor() as f32;
        let scale = if scale > 0.1 { scale } else { 1.0 };
        let pos = gfx.window.outer_position().unwrap_or_default();
        let x = (pos.x as f32 / scale).round() as i32;
        let y = (pos.y as f32 / scale).round() as i32;
        let w = (size.width as f32 / scale).round() as i32;
        let h = (size.height as f32 / scale).round() as i32;
        self.settings.win = Some([x, y, w, h]);
    }

    fn create_window(&mut self, el: &ActiveEventLoop) {
        let mut attrs = Window::default_attributes()
            .with_title("Sumire")
            .with_inner_size(LogicalSize::new(900.0, 780.0))
            .with_min_inner_size(LogicalSize::new(480.0, 420.0));
        if let Some([x, y, w, h]) = self.settings.win {
            attrs = attrs
                .with_inner_size(LogicalSize::new(w as f32, h as f32))
                .with_position(LogicalPosition::new(x as f32, y as f32));
        }

        let template = ConfigTemplateBuilder::new().with_alpha_size(8);
        let picked = DisplayBuilder::new()
            .with_window_attributes(Some(attrs))
            .build(el, template, |mut cfgs| cfgs.next().unwrap());
        let (window, gl_config) = match picked {
            Ok(v) => v,
            Err(e) => {
                self.error = Some(format!("无法初始化 OpenGL: {e}"));
                return;
            }
        };
        let window = match window {
            Some(w) => w,
            None => {
                self.error = Some("无法创建窗口".to_string());
                return;
            }
        };

        let raw = match window.window_handle() {
            Ok(h) => h.as_raw(),
            Err(e) => {
                self.error = Some(format!("窗口句柄不可用: {e}"));
                return;
            }
        };
        let display = gl_config.display();

        let ctx_attrs = ContextAttributesBuilder::new().build(Some(raw));
        let not_current = match unsafe { display.create_context(&gl_config, &ctx_attrs) } {
            Ok(c) => c,
            Err(e) => {
                self.error = Some(format!("创建 GL 上下文失败: {e}"));
                return;
            }
        };

        let size = window.inner_size();
        let sw = NonZeroU32::new(size.width.max(1)).unwrap();
        let sh = NonZeroU32::new(size.height.max(1)).unwrap();
        let surf_attrs = SurfaceAttributesBuilder::<WindowSurface>::new().build(raw, sw, sh);
        let surface = match unsafe { display.create_window_surface(&gl_config, &surf_attrs) } {
            Ok(s) => s,
            Err(e) => {
                self.error = Some(format!("创建 GL 表面失败: {e}"));
                return;
            }
        };
        let context = match not_current.make_current(&surface) {
            Ok(c) => c,
            Err(e) => {
                self.error = Some(format!("GL 上下文置为当前失败: {e}"));
                return;
            }
        };
        let _ = surface.set_swap_interval(&context, SwapInterval::Wait(NonZeroU32::new(1).unwrap()));

        let gl = Arc::new(unsafe {
            glow::Context::from_loader_function_cstr(|s| display.get_proc_address(s))
        });

        let egui_state = egui_winit::State::new(
            self.ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            None,
        );

        let painter = match egui_glow::Painter::new(gl.clone(), "", None, false) {
            Ok(p) => p,
            Err(e) => {
                self.error = Some(format!("egui 渲染器初始化失败: {e}"));
                return;
            }
        };

        let base_px = self.settings.size * (96.0 / 72.0);
        let fam = if self.settings.font.is_empty() {
            None
        } else {
            Some(self.settings.font.as_str())
        };
        // 英文也优先用所选字体自带的拉丁字形，缺字时才回退系统字体。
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
        // 预载线程与 UI 线程共用插图缓存：同一张大图只解码一次，
        // 预载慢一帧时 UI 现场画也能直接命中已解好的图。
        self.prefetcher = self.renderer.as_ref().map(|r| {
            crate::render::prefetch::PagePrefetcher::new(r.fonts.clone(), r.store.clone())
        });
        self.painter = Some(painter);
        self.state = Some(egui_state);
        self.gfx = Some(Gfx {
            window,
            gl,
            context,
            surface,
            _display: display.clone(),
        });
        self.apply_top();
    }

    pub fn open_path(&mut self, path: &Path) {
        crate::mem_stage("open_path 入口");
        if self.lib_rx.is_some() {
            self.lib_rx = None;
            self.lib = Library::scan();
        }
        crate::mem_stage("书架扫描");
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
        crate::mem_stage("build_styles");
        let (w, h) = match &self.gfx {
            Some(g) => {
                let s = g.window.inner_size();
                (s.width as f32, s.height as f32)
            }
            None => (900.0, 720.0),
        };
        let id = book.id.clone();
        self.cur_key = if id.is_empty() {
            path.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default()
        } else {
            id.clone()
        };
        let mut reader = Reader::new(book, styles, w, h.max(1.0));
        crate::mem_stage("Reader::new");
        reader.spacing = self.settings.spacing;
        reader.para_gap = self.settings.para_gap;
        reader.pad_x = self.settings.pad_x;
        reader.pad_y = self.settings.pad_y;
        reader.indent = self.settings.indent.round() as usize;
        reader.zone = self.settings.zone;
        let resume = self.progress.get(&id).unwrap_or((0, 0));
        if !reader.load_chapter(resume.0) {
            reader.load_chapter(0);
        }
        crate::mem_stage("load_chapter");
        reader.relayout(Some(resume.1));
        crate::mem_stage("relayout");
        reader.snap_to_page();
        self.reader = Some(reader);
        crate::mem_stage("打开书+排版");
        self.canvas_key = None;
        self.canvas_missing = None;
        self.sidebar = false;
        self.bars_hidden = true;
        self.lib.touch_open(&path);
    }

    fn resize_surface(&mut self) {
        let gfx = match &self.gfx {
            Some(g) => g,
            None => return,
        };
        let size = gfx.window.inner_size();
        let w = match NonZeroU32::new(size.width) {
            Some(v) => v,
            None => return,
        };
        let h = match NonZeroU32::new(size.height) {
            Some(v) => v,
            None => return,
        };
        gfx.surface.resize(&gfx.context, w, h);
    }

    fn paint(&mut self) {
        let trace = std::env::var_os("SUMIRE_TRACE").is_some();
        let t_ui0 = Instant::now();
        let raw_input = {
            let gfx = match &self.gfx {
                Some(g) => g,
                None => return,
            };
            let state = match &mut self.state {
                Some(s) => s,
                None => return,
            };
            state.take_egui_input(&gfx.window)
        };

        let ctx = self.ctx.clone();
        let full = ctx.run_ui(raw_input, |ui| {
            self.build_ui(ui);
        });
        let t_ui = t_ui0.elapsed();
        let egui::FullOutput {
            platform_output,
            shapes,
            textures_delta,
            pixels_per_point,
            ..
        } = full;

        if let (Some(state), Some(gfx)) = (&mut self.state, &self.gfx) {
            state.handle_platform_output(&gfx.window, platform_output);
        }

        let prims = ctx.tessellate(shapes, pixels_per_point);
        let (size, gl) = match &self.gfx {
            Some(g) => (g.window.inner_size(), g.gl.clone()),
            None => return,
        };
        let painter = match &mut self.painter {
            Some(p) => p,
            None => return,
        };

        unsafe {
            use glow::HasContext;
            gl.clear_color(0.10, 0.10, 0.11, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
        }
        let mut textures_delta = textures_delta;
        painter.paint_and_update_textures(
            [size.width, size.height],
            pixels_per_point,
            &prims,
            &mut textures_delta,
        );
        if let Some(gfx) = &self.gfx {
            if let Err(e) = gfx.surface.swap_buffers(&gfx.context) {
                self.error = Some(format!("交换缓冲失败: {e}"));
            }
        }
        let t_gl = t_ui0.elapsed() - t_ui;

        if self.quit {
            return;
        }
        self.autosave();
        // 空闲帧先把上一页 / 下一页渲染成纹理缓存，下一次翻页起手与落位
        // 直接复用，动画不会因为整页重渲染而掉帧。
        let t_pre0 = Instant::now();
        self.prefetch_pages();
        if self.mem_diag {
            self.mem_report();
        }
        if trace {
            let t_pre = t_pre0.elapsed();
            let total = t_ui0.elapsed();
            if total.as_millis() >= 20 {
                eprintln!(
                    "帧 breakdown: ui={:.1}ms gl={:.1}ms pre={:.1}ms total={:.1}ms",
                    t_ui.as_secs_f64() * 1000.0,
                    t_gl.as_secs_f64() * 1000.0,
                    t_pre.as_secs_f64() * 1000.0,
                    total.as_secs_f64() * 1000.0
                );
            }
        }
        if let Some(r) = &self.reader {
            if r.press.is_some() {
                self.redraw();
            }
        }
    }

    fn redraw(&self) {
        if let Some(g) = &self.gfx {
            g.window.request_redraw();
        }
    }

    fn persist(&mut self) {
        self.track_geometry();
        if let Some(r) = &mut self.reader {
            let id = r.book.id.clone();
            let path = r.book.path.clone();
            let ch = r.chapter;
            let off = r.top_offset();
            let pct = r.book_percent();
            self.progress.set(&id, ch, off, pct);
            self.lib.touch_open(&path);
        }
        self.settings.save();
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gfx.is_none() {
            self.create_window(el);
        }
        if let Some(p) = self.pending_open.take() {
            self.open_path(&p);
        }
        if let Some(g) = &self.gfx {
            g.window.request_redraw();
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if self.gfx.is_none() {
            return;
        }
        // RedrawRequested 这个事件本身也会被 egui-winit 标成「需要重画」：
        // 照着它再 request_redraw 就会一帧接一帧地自我触发，空闲时也按屏幕刷新率
        // 空转（实测 120Hz 白烧 20% 以上的 CPU）。这一帧已经在画了，只对其余事件请求重画。
        let is_redraw = matches!(&event, WindowEvent::RedrawRequested);
        if let (Some(state), Some(gfx)) = (&mut self.state, &self.gfx) {
            let resp = state.on_window_event(&gfx.window, &event);
            if resp.repaint && !is_redraw {
                gfx.window.request_redraw();
            }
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
            WindowEvent::Resized(_) => {
                self.track_geometry();
                self.resize_surface();
                self.redraw();
            }
            WindowEvent::RedrawRequested => {
                let trace = std::env::var_os("SUMIRE_TRACE").is_some();
                let t0 = Instant::now();
                self.paint();
                if trace {
                    let ms = t0.elapsed().as_millis();
                    if ms >= 28 {
                        eprintln!("慢帧 {ms}ms");
                    }
                }
                if self.quit {
                    el.exit();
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
                // 正在等封面图：把拖进来的图片写进书的封面，不当作打开书籍
                if let Some(book) = self.cover_target.clone() {
                    self.cover_target = None;
                    if crate::library::set_cover(&book, &path) {
                        self.covers.clear();
                        let t = self.ctx.input(|i| i.time);
                        self.toast = Some(("封面已更换".to_string(), t));
                    } else {
                        self.error = Some("这个文件不是可用的图片".to_string());
                    }
                    self.redraw();
                    return;
                }
                self.open_path(&path);
                self.redraw();
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                self.resize_surface();
                self.redraw();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _el: &ActiveEventLoop) {
        if self.ctx.has_requested_repaint() {
            if let Some(g) = &self.gfx {
                g.window.request_redraw();
            }
        }
    }
}

pub fn run(path: Option<PathBuf>) -> Result<(), Box<dyn std::error::Error>> {
    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = App::new();
    app.pending_open = path;
    event_loop.run_app(&mut app)?;
    Ok(())
}