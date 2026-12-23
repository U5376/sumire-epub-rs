//! 应用外壳：winit 收事件 + egui 排版交互 + CPU 光栅化上屏。
//!
//! 路线 A：不再依赖 GL/EGL。egui 只负责「排版、命中测试、生成三角形图元」，
//! 图元由 [`crate::platform::raster`] 扫描线光栅化进 [`CpuSurface`]，
//! 再由 [`Presenter`] 把脏区推到窗口（桌面 softbuffer / 安卓 ANativeWindow）。
//! 好处是整条链路可无窗口跑单测，老机器也不必背一整个驱动栈。

pub mod ui;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
#[cfg(not(target_os = "android"))]
use winit::dpi::{LogicalPosition, LogicalSize};
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

use crate::epub::Book;
use crate::library::Library;
use crate::platform::cpu::{CpuSurface, Rect};
use crate::platform::raster::{raster_frame, TextureStore};
use crate::platform::Presenter;
use crate::reader::Reader;
use crate::render::{glyph, Renderer};
use crate::settings::{books_dir, Bookmarks, Highlights, Progress, Settings};

/// 窗口 + 上屏后端 + 软件帧缓冲 + egui 纹理存储。
///
/// 四者绑定在同一次生命周期里：窗口重建（安卓切后台回来）时整组一起换，
/// 但阅读状态、排版结果、插图缓存留在 [`App`] 上，恢复后不必重排重解码。
pub struct Gfx {
    pub window: Rc<Window>,
    pub presenter: Box<dyn Presenter>,
    pub surface: CpuSurface,
    pub tex: TextureStore,
}

pub struct App {
    pub gfx: Option<Gfx>,
    pub ctx: egui::Context,
    pub state: Option<egui_winit::State>,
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
    /// 书架封面纹理：key → (纹理像素宽度, 纹理)。纹理按格子实际像素解码，
    /// 窗口尺寸跨过档位时才重传，见 `ui::cover_tex`。
    pub covers: std::collections::HashMap<String, (u32, Option<egui::TextureHandle>)>,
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
    /// 搜索框长按 / 右键菜单的弹出位置（屏幕坐标）。安卓没有 Ctrl+V，粘贴 / 复制靠这个菜单。
    pub search_menu: Option<egui::Pos2>,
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
    /// 待确认删除的书：弹确认框问「要不要连磁盘上的文件一起删」。
    pub shelf_del: Option<PathBuf>,
    /// 确认框里的勾选项：同时删除源文件。
    pub shelf_del_file: bool,
    /// 备份目录列表缓存（`None` 表示还没扫过；备份 / 还原后置空重扫）。
    /// 缓存在这里是为了避免设置窗口开着时每帧都去读一次目录。
    pub backups: Option<Vec<(String, PathBuf)>>,
    /// 导入界面（`Some` 即打开）：两栏式智能导入 + 目录浏览。
    pub import: Option<crate::importer::ImportUi>,
    /// 等待拖入图片替换封面的书。
    pub cover_target: Option<PathBuf>,
    /// 内存诊断开关（`SUMIRE_MEM=1`）：每 2 秒打印一次各缓存占用。
    pub mem_diag: bool,
    /// 本进程是否已经自动弹过一次存储权限申请（用户从系统授权页返回后不再自动重复弹，避免死循环）。
    pub perm_asked: bool,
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
            // 老书库（这次改造之前导入的）还没有独立封面：covers 目录还空着时，
            // 在后台把整库封面补一遍，补完再发一次书库让书架换用新封面。
            // 只补这一轮：目录里已经有封面就说明迁移过了，之后新书由导入流程自己生成，
            // 免得每次启动都把没有内嵌封面的书重新解压一遍。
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
            search_menu: None,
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
            shelf_del: None,
            shelf_del_file: false,
            backups: None,
            import: None,
            perm_asked: false,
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
        // 启动线程会发两次书库：先发扫描结果让书架立刻可用，补完封面后再发一次。
        // 所以这里要一直收到通道断开为止，中途不能把接收端丢掉。
        let mut got = false;
        if let Some(rx) = &self.lib_rx {
            loop {
                match rx.try_recv() {
                    Ok(lib) => {
                        self.lib = lib;
                        got = true;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.lib_rx = None;
                        break;
                    }
                }
            }
        }
        if got {
            // 封面文件可能有新增（老书库补转码）：旧纹理作废，下一帧重新加载。
            self.covers.clear();
            crate::mem_stage("书架就绪");
            self.redraw();
        }
    }

    /// 推进导入界面的后台扫描 / 导入进度；导入完成时整体换上新书库。
    fn poll_import(&mut self) {
        let now = self.ctx.input(|i| i.time);
        let lib = match self.import.as_mut() {
            Some(ui) => ui.poll(now),
            None => None,
        };
        if let Some(lib) = lib {
            self.lib = lib;
            // 封面文件刚生成 / 被替换：旧纹理全部作废，下一帧重新加载。
            self.covers.clear();
            self.redraw();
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
        // 安卓窗口尺寸由 Activity 决定（本来就是全屏），设内尺寸反而会和 Surface 打架。
        let attrs = Window::default_attributes().with_title("Sumire");
        #[cfg(not(target_os = "android"))]
        let attrs = {
            let mut attrs = attrs
                .with_inner_size(LogicalSize::new(900.0, 780.0))
                .with_min_inner_size(LogicalSize::new(480.0, 420.0));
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
        let tex = TextureStore::new();

        let egui_state = egui_winit::State::new(
            self.ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            None,
        );

        // 渲染器与预载线程不依赖窗口：安卓切后台再回来会重建 Surface，
        // 这时沿用已有的字体与插图缓存，别把已解码的图整批丢掉。
        if self.renderer.is_none() {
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
        }
        self.state = Some(egui_state);
        self.gfx = Some(Gfx {
            window,
            presenter,
            surface,
            tex,
        });
        self.apply_top();
    }

    /// 丢掉与窗口 / 上屏绑定的全部资源，保留阅读状态与 CPU 侧的排版结果。
    ///
    /// 安卓切后台、旋转屏幕时系统会收回 Surface：`ANativeWindow*` 随之失效，
    /// 这时必须整组丢弃（恢复时由 `resumed` 重建窗口与表面），
    /// 否则下一次 `ANativeWindow_lock` 会失败在已销毁的窗口上。
    ///
    /// 桌面端不会走到这里（窗口不会中途失效）。
    fn drop_gpu(&mut self) {
        // egui 纹理句柄全部失效：不清掉的话恢复后画的是上一轮纹理存储里
        // 不存在的 id，页画布 / 封面 / 主题缩略图会变成黑块。
        self.page_cache.clear();
        self.covers.clear();
        self.theme_tex.clear();
        self.canvas = None;
        if let Some(z) = &mut self.zoom {
            z.tex = None;
        }
        if let Some(f) = &mut self.flip {
            f.tex = None;
            f.alt = None;
        }
        self.state = None;
        self.gfx = None;
        // 字体图集也是 egui 侧的纹理：重设字体强制 egui 重建图集，
        // 下一帧会把整张图集重新上传进新的 TextureStore（否则界面文字全部消失）。
        // install_fonts 每次都会换一组不同的内部字体键名，保证 set_fonts 不会因为
        // 「定义与之前相等」被 egui 跳过（跳过的话新 TextureStore 里没有图集，
        // 文字会变成一堆色块）。
        let ui_pref = if self.settings.font.is_empty() {
            None
        } else {
            Some(self.settings.font.clone())
        };
        ui::install_fonts(&self.ctx, &self.font_db, ui_pref.as_deref());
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
        let Some(gfx) = &mut self.gfx else { return };
        let size = gfx.window.inner_size();
        let (w, h) = (size.width.max(1), size.height.max(1));
        // 帧缓冲与上屏缓冲必须同尺寸：尺寸对不上时 present 会裁掉一部分。
        gfx.surface.resize(w, h);
        gfx.presenter.resize(w, h);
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
        let Some(gfx) = &mut self.gfx else { return };

        // egui 是全量重绘模型：每帧都从背景铺起，所以整屏先刷成与旧 GL 清屏
        // 一致的底色，再把图元叠上去。铺满全屏的 memset 是纯带宽操作，
        // 相比后面逐三角形的纹理采样可以忽略。
        let (sw, sh) = gfx.surface.size();
        gfx.surface.fill_rect(Rect::new(0, 0, sw, sh), [26, 26, 28, 255]);
        let mut td = textures_delta;
        // 新纹理先写入；不再引用的纹理等本帧画完再释放（egui 的 free 语义是「画完再删」），
        // 否则本帧仍在引用的整页画布会被提前摘掉，闪一帧纯白。
        gfx.tex.apply_set(&mut td);
        raster_frame(&mut gfx.surface, &prims, &gfx.tex, pixels_per_point, None);
        gfx.tex.apply_free(&mut td);
        // 整屏提交：软渲染的帧缓冲没有「交换链」，present 就是一次带宽拷贝，
        // 再按图元包围盒切脏区省不了多少，却要额外维护脏区并集。
        if !gfx.presenter.present(&gfx.surface, Rect::new(0, 0, sw, sh)) {
            self.error = Some("上屏失败".to_string());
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
                    "帧 breakdown: ui={:.1}ms present={:.1}ms pre={:.1}ms total={:.1}ms",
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
        crate::debug_log("resumed enter");
        if self.gfx.is_none() {
            self.create_window(el);
        }
        // 已有存储权限就把用户可见的 `/storage/emulated/0/sumire-epub-rs` 根目录及
        // fonts/ backup/ 补建出来；没权限的自动申请放到 `about_to_wait` 首帧后做
        // （Android 7 上在 resumed 同一拍里调 requestPermissions 偶尔拉不起授权框）。
        if crate::platform::perm::has_storage_permission()
            && crate::paths::android_public_root().is_some()
        {
            crate::settings::ensure_user_layout();
        }
        if let Some(p) = self.pending_open.take() {
            self.open_path(&p);
        }
        if let Some(g) = &self.gfx {
            g.window.request_redraw();
        }
        crate::debug_log("resumed done");
    }

    /// 安卓切后台 / 旋转：Surface 已被系统收回，先把 GPU 侧资源整体丢掉，
    /// 下次 `resumed` 重建窗口与表面。桌面端不会走到这里。
    fn suspended(&mut self, _el: &ActiveEventLoop) {
        crate::debug_log("suspended");
        self.persist();
        self.drop_gpu();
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
        // 安卓：首帧之后再申请存储权限（每个进程只自动弹一次，回来还没授权的话
        // 留给用户手动在导入弹窗 / 设置里点「去授权」）。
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
        if self.ctx.has_requested_repaint() {
            if let Some(g) = &self.gfx {
                g.window.request_redraw();
            }
        }
    }
}

/// 按当前平台建上屏后端。
///
/// 桌面用 softbuffer（`Rc<Window>` 同时充当 display 与 window 句柄）；
/// 安卓从 winit 的 `RawWindowHandle::AndroidNdk` 拿到 `ANativeWindow*`，
/// 直写 Surface，不碰 GL/EGL。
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

/// Android 上 `EventLoop` 必须绑定 `AndroidApp` 才能建（没有全局单例）。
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