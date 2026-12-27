//! 界面层公共部分：`build_ui` 分发、动画时钟、返回键、顶栏 / 提示等共享组件。
//!
//! 各屏幕分文件实现：
//! - `shelf.rs`  书架（含我的 / 书籍详情 / 移除确认 / 排序页）
//! - `reader.rs` 阅读页（画布、翻页动画、顶底栏、底部设置面板、目录抽屉、选区笔记、搜索）
//! - `settings.rs` 完整设置页（书架与阅读器共用）
//! - `import.rs` 导入页（智能导书 / 手机目录）

mod import;
pub(crate) mod cover;
pub(crate) mod reader;
mod settings;
mod shelf;

/// 供 `--uitest` harness 复用真实网格几何（避免测试里硬编码旧几何）。
#[cfg(not(target_os = "android"))]
pub(crate) use shelf::shelf_grid;

use crate::app::{App, DrawerDelMenu, DrawerSbDrag, View};
use crate::epub::Book;
use crate::render::glyph;
use crate::settings::{Bookmark, Highlight};
use crate::ui::{Color, Icon, Pos, Rect, Style, Ui};

pub const SHELF_BLUE: Color = Color::rgb(0x65, 0xA7, 0xFF);
pub const TOP_H: f32 = 56.0;
pub const NAV_H: f32 = 56.0;
pub const ACCENT: Color = Color::rgb(0x65, 0xA7, 0xFF);
/// 界面缩放缓应用防抖（秒）：连续点步进器只累计数值，空闲这么久才真正换 scale。
const UI_SCALE_DEBOUNCE: f64 = 0.08;

/// 控件 id：字符串 + 序号做 FNV 混合（非 0）。
pub fn wid(s: &str, k: i64) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= (k as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let h = h ^ (h >> 29);
    if h == 0 {
        1
    } else {
        h
    }
}

/// 缓动：三次缓出（跟手松手 / 仿真剥页用，起步快、收尾慢）。
pub fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// 缓动：smoothstep（点击翻页从静止起步用）。
/// 三次缓出在 t=0 的斜率是 3，点击翻页第一帧就会跳掉约五分之一屏，看着不如拖动顺；
/// smoothstep 起步和收尾速度都为 0，整段位移均匀加速再减速。
pub fn ease_smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 非线性被压：`approach(cur, target, step)`。
pub fn approach(cur: f32, target: f32, step: f32) -> f32 {
    if cur < target {
        (cur + step).min(target)
    } else if cur > target {
        (cur - step).max(target)
    } else {
        cur
    }
}

/// 把 UTF-8 字符串按显示宽度截到 `max_w` 内（用于列表标题）。
pub fn fit_text(ui: &Ui, s: &str, max_w: f32, px: f32, bold: bool) -> String {
    ui.fit_text(s, max_w, px, bold)
}

/// 字体族列表（按 family 去重；用户 fonts 目录里的字体排最上面，其余按字母序）。
pub fn font_families(db: &fontdb::Database) -> Vec<String> {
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
    sys.retain(|n| !user.iter().any(|u| u == n));
    user.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    sys.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    user.extend(sys);
    user
}

/// 章节标题（取不到时用「未命名章节」）。
pub fn chapter_name(r: &crate::reader::Reader, ch: usize) -> String {
    let t = r.title_at(ch).trim();
    if t.is_empty() {
        "未命名章节".to_string()
    } else {
        t.to_string()
    }
}

/// 书签条目文案：章节名 + 本章页码（按当前排版现算）。
pub fn mark_label_at(r: &crate::reader::Reader, cur: usize, ch: usize, off: usize) -> String {
    let title = chapter_name(r, ch);
    if ch == cur {
        let (pg, n) = r.page_no_at(off);
        format!("{title} · {}", pg_label(pg, n))
    } else {
        title
    }
}

pub fn pg_label(pg: usize, n: usize) -> String {
    format!("第 {} / {} 页", pg + 1, n.max(1))
}

/// 从阅读视图截取一段原文，展开 ruby 占位符并附带注音标记，供书签 / 笔记本地保存与显示。
/// 标记格式：`\x01底字数:注音\x02` 紧跟在注音底字之后。
pub(crate) fn quote_markup(view: &crate::text::ReaderView, a: usize, b: usize) -> String {
    let mut out = String::new();
    let end = b.min(view.text.len());
    let start = a.min(end);
    for i in start..end {
        let mut is_ruby = false;
        for u in &view.rubies {
            if u.start == i {
                is_ruby = true;
                let base: String = u.base.chars().filter(|c| *c != crate::text::IMG_MARK && *c != crate::text::IMG_PH).collect();
                let blen = base.chars().count();
                if blen == 0 {
                    continue;
                }
                for ch in base.chars() {
                    if ch != '\u{1}' && ch != '\u{2}' && ch != '\n' && ch != '\r' {
                        out.push(ch);
                    }
                }
                let rt: String = u.rt.chars().filter(|c| *c != '\u{1}' && *c != '\u{2}' && *c != '\n' && *c != '\r' && *c != '|').collect();
                if !rt.is_empty() && base.chars().count() > 0 {
                    // 底字在 out 里的字符数（过滤控制符后可能少，但通常相等）
                    out.push('\u{1}');
                    out.push_str(&blen.to_string());
                    out.push(':');
                    out.push_str(&rt);
                    out.push('\u{2}');
                }
                break;
            }
        }
        if is_ruby {
            continue;
        }
        let ch = view.text[i];
        if ch == crate::text::IMG_PH || ch == crate::text::RULE_PH {
            continue;
        }
        if ch == '\n' || ch == '\r' {
            out.push(' ');
        } else if ch != '\u{1}' && ch != '\u{2}' {
            out.push(ch);
        }
    }
    out
}

/// 页脚全书页码：`x/y`，页数尚未统计出来时显示 `…`（旧版 page_label）。
pub fn page_label(cur: Option<usize>, total: Option<usize>) -> String {
    match (cur, total) {
        (Some(c), Some(t)) => format!("{c}/{t}"),
        (c, t) => format!(
            "{}/{}",
            c.map(|v| v.to_string()).unwrap_or_else(|| "…".to_string()),
            t.map(|v| v.to_string()).unwrap_or_else(|| "…".to_string())
        ),
    }
}

/// 划线预设色：参考阅读器`HighLighter` 四个标记色。
pub const HL_PRESETS: [[u8; 3]; 4] = [
    [0xFF, 0x72, 0x00],
    [0x56, 0xBB, 0x36],
    [0x42, 0xA9, 0xF1],
    [0xA4, 0x5F, 0xDF],
];

pub fn hl_color(c: [u8; 3]) -> Color {
    Color::rgb(c[0], c[1], c[2])
}

/// 书架页里一本书的显示名。
pub fn book_title(e: &crate::library::Entry) -> String {
    let t = e.title.trim();
    if t.is_empty() {
        e.path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "未命名".to_string())
    } else {
        t.to_string()
    }
}

pub fn human_size(b: u64) -> String {
    if b >= 1 << 20 {
        format!("{:.1} MB", b as f64 / (1 << 20) as f64)
    } else if b >= 1 << 10 {
        format!("{:.0} KB", b as f64 / (1 << 10) as f64)
    } else {
        format!("{b} B")
    }
}

impl App {
    // ---------------- 侧边目录开合 ----------------

    /// 侧边目录面板宽：竖屏 `0.8875 * W`，横屏 `0.618 * W`（手册 §3.1）。
    pub fn drawer_w(&self, w: f32, h: f32) -> f32 {
        let k = if w > h { 0.618 } else { 0.8875 };
        (w * k).min(w - 1.0)
    }

    /// 打开侧边目录（400ms Decelerate）。`tab` 为 None 时保留当前 tab；首次打开默认「目录」并滚到当前章。
    pub fn drawer_open(&mut self, tab: Option<u8>) {
        if let Some(t) = tab {
            self.drawer_select_tab(t);
        }
        self.sidebar = true;
        self.sidebar_from = self.sidebar_t;
        self.sidebar_to = 1.0;
        self.sidebar_t0 = self.time;
        self.sidebar_dur = 0.4;
        self.sidebar_anim = true;
        self.drawer_drag = None;
        self.toc_press = None;
        self.toc_lp_done = false;
        self.drawer_scroll_to_current = true;
        // 打开目录先亮 0.5 秒滚动条，让用户知道滑块存在；之后无活动再渐隐。
        self.drawer_sb_t = self.time;
        self.drawer_sb_last = self.toc_scroll;
        // 打开目录时收起面板 / 工具栏残留
        self.show_panel = false;
        self.bars_shown = false;
    }

    /// 关闭侧边目录（400ms Decelerate；带速度时按 ViewPager 公式算时长，上限 400ms）。
    pub fn drawer_close(&mut self, vx: f32) {
        self.sidebar = false;
        self.sidebar_from = self.sidebar_t;
        self.sidebar_to = 0.0;
        self.sidebar_t0 = self.time;
        let dur = if vx.abs() > 1.0 && self.drawer_panel_w > 1.0 {
            let dist = self.sidebar_from * self.drawer_panel_w;
            (1000.0 * (dist / vx.abs()) * 0.25).clamp(0.12, 0.4)
        } else {
            0.4
        };
        self.sidebar_dur = dur;
        self.sidebar_anim = true;
        self.drawer_drag = None;
        self.toc_press = None;
        self.toc_lp_done = false;
        self.drawer_del_menu = None;
        self.drawer_lp_done = false;
    }

    /// 选中目录 tab（带 250ms 橡皮筋指示条动画）。
    pub fn drawer_select_tab(&mut self, t: u8) {
        let t = t.min(2);
        if self.toc_tab != t {
            self.tab_ind_from = self.toc_tab as f32;
            self.tab_ind_to = t as f32;
            self.tab_ind_t0 = self.time;
            self.toc_tab = t;
            self.toc_scroll = 0.0;
            self.toc_press = None;
            self.toc_lp_done = false;
            self.drawer_del_menu = None;
            self.drawer_lp_done = false;
        }
    }
}

impl App {
    // ---------------- 帧时钟 ----------------

    /// 每帧开头推进动画与后台轮询。
    pub fn ui_tick(&mut self, now: f64) {
        // 界面缩放防抖到期：一次性应用最终 scale（换 scale 会让整页字形缓存全部失效重栅格化）。
        if self.ui_scale_pending.is_some() && now - self.ui_scale_pending_at >= UI_SCALE_DEBOUNCE {
            self.apply_pending_ui_scale();
        }
        // 先把后台已渲染好的本页 / 邻页收进缓存、把邻章预载装上，
        // 这样同一帧里的点按 / 拖动翻页就能直接命中，不会等 paint 末尾才收而退回同步现画。
        self.collect_prefetched();
        let _ = self.poll_chapter_preloads();
        let dt = if self.input.dt > 0.0 { self.input.dt } else { 0.016 };
        // 无标题栏：按住左键 0.35s 不动 → 进入系统拖动窗口（长按拖动可移动窗口）
        if let Some((t0, _, _)) = self.borderless_hold {
            if !self.input.down || !self.settings.borderless {
                self.borderless_hold = None;
            } else if now - t0 >= 0.35 {
                self.borderless_hold = None;
                self.input.cancel(now);
                self.press = None;
                #[cfg(not(target_os = "android"))]
                if let Some(w) = self.window.clone() {
                    let _ = w.drag_window();
                }
                self.redraw();
            }
        }
        // 面板 / 抽屉 / 工具栏
        let goal = if self.bars_shown { 1.0 } else { 0.0 };
        self.bars_t = approach(self.bars_t, goal, dt / 0.16);
        let goal = if self.show_panel { 1.0 } else { 0.0 };
        self.panel_t = approach(self.panel_t, goal, dt / 0.22);
        // 侧边目录：400ms DecelerateInterpolator(1.0)（拖动时 sidebar_anim=false，手势直接写 sidebar_t）
        if self.sidebar_anim {
            let p = ((now - self.sidebar_t0) / self.sidebar_dur.max(0.05) as f64).clamp(0.0, 1.0) as f32;
            let k = 1.0 - (1.0 - p) * (1.0 - p);
            self.sidebar_t = self.sidebar_from + (self.sidebar_to - self.sidebar_from) * k;
            if p >= 1.0 {
                self.sidebar_t = self.sidebar_to;
                self.sidebar_anim = false;
                if self.sidebar_to <= 0.001 {
                    self.sidebar_t = 0.0;
                    self.drawer_drag = None;
                    self.drawer_sb_drag = None;
                    // 收起动画彻底结束后再复位列表滚动量：动画过程中归零会让内容先跳回顶部。
                    self.toc_scroll = 0.0;
                }
            }
        }
        // ZYTabView 指示条切换：250ms 橡皮筋（左边界 accelerate(3)，右边界 decelerate(3)）
        if self.tab_ind_t0 >= 0.0 {
            let p = ((now - self.tab_ind_t0) / 0.25).clamp(0.0, 1.0) as f32;
            if p >= 1.0 {
                self.tab_ind_from = self.tab_ind_to;
                self.tab_ind_t0 = -1.0;
            }
        }

        // 排版参数防抖应用
        if self.typo_dirty && now - self.typo_at >= 0.09 {
            self.apply_read_style();
        }
        // 主书架二次确认退出：延迟一点（留出提示与按键抖动缓冲）后再真正退出
        if let Some(t) = self.quit_at {
            if now >= t {
                self.quit_at = None;
                self.quit = true;
            }
        }
        // 提示条过期
        if let Some((_, t)) = &self.toast {
            if now - *t > self.toast_dur {
                self.toast = None;
            }
        }
        // 进度条浮窗（跳转后带返回按钮的章节页码提示）5 秒后自动消失
        if let Some((_, _, t0)) = self.seek_from {
            if now - t0 > reader::SEEK_BACK_SECS + 0.05 {
                self.seek_from = None;
            }
        }
        // 阅读页：后台逐章统计全书页码（页脚 x/y），每帧 6ms 预算；完成后 pages_pending 变 false
        // 统计完成后写入磁盘缓存（pages.txt），下次打开同一本书同一排版不再重排整本
        if self.reading {
            self.sync_pages_memo();
        }
        // 书架过伸回弹（0.28s ease-out 回 0）
        if self.shelf_over_anim {
            let p = ((now - self.shelf_over_t0) / 0.28).clamp(0.0, 1.0) as f32;
            self.shelf_over = self.shelf_over_from * (1.0 - ease_out(p));
            if p >= 1.0 {
                self.shelf_over = 0.0;
                self.shelf_over_anim = false;
            }
        }
        // 文件夹页过伸回弹（独立状态，与主书架互不干扰）
        if self.folder_over_anim {
            let p = ((now - self.folder_over_t0) / 0.28).clamp(0.0, 1.0) as f32;
            self.folder_over = self.folder_over_from * (1.0 - ease_out(p));
            if p >= 1.0 {
                self.folder_over = 0.0;
                self.folder_over_anim = false;
            }
        }
        // 图片后台交付
        let mut gen_new = None;
        if let Some(r) = &mut self.renderer {
            r.poll_images();
            gen_new = Some(r.img_gen());
        }
        if let Some(g) = gen_new {
            if g != self.prefetch_gen {
                self.prefetch_gen = g;
                if self.canvas_missing.is_some() {
                    self.canvas_key = None;
                }
            }
        }
        if self.reader.is_some() {
            if let Some(r) = &self.renderer {
                if r.img_busy() {
                    // 低频续帧等图落地
                    self.next_anim = self.next_anim.min(std::time::Instant::now());
                }
            }
        }
        // 导入任务轮询
        if let Some(imp) = &mut self.import {
            if let Some(lib) = imp.poll(now) {
                self.lib = lib;
                if let Some((msg, t)) = imp.note.take() {
                    self.toast = Some((msg, t));
                }
            }
        }
        // 点按翻页动画结束
        if let Some(t) = &self.turn {
            if t.neighbor.is_some() && now - t.t0 >= t.dur {
                let dir = t.dir;
                self.turn = None;
                self.apply_turn(dir);
            }
        }
        // 跟手翻页松手后的补完 / 回弹
        let mut done_commit = false;
        if let Some(d) = &mut self.drag_turn {
            if let Some(rel) = d.release {
                let p = ((now - rel.t0) / rel.dur).clamp(0.0, 1.0) as f32;
                // 三次 Hermite：起点速度 = 松手瞬间手指速度，终点速度 = 0；
                // 慢拖停手释放不会突然加速起跳，快甩则顺着惯性减速，首帧无跳变。
                let u = p;
                let u2 = u * u;
                let u3 = u2 * u;
                let h00 = 2.0 * u3 - 3.0 * u2 + 1.0;
                let h10 = u3 - 2.0 * u2 + u;
                let h01 = -2.0 * u3 + 3.0 * u2;
                d.fx = h00 * rel.from + h10 * (rel.v0 * rel.dur as f32) + h01 * rel.to;
                if p >= 1.0 {
                    done_commit = rel.commit;
                    d.release = None;
                    if !rel.commit {
                        d.fx = 0.0;
                    }
                }
            }
        }
        if done_commit {
            if let Some(d) = self.drag_turn.take() {
                self.apply_turn(d.dir);
            }
        } else if self
            .drag_turn
            .as_ref()
            .is_some_and(|d| d.release.is_none() && !self.input.down && self.press.is_none())
        {
            // 手指已离开且画布手势也已结束（release 帧由 reader_gesture 结算翻页），
            // 不能在 release 帧的 tick 里先清掉，否则跟手翻页松手永不落地。
            self.drag_turn = None;
        }
        // 上滑退出动画
        if let Some((t0, _)) = self.exit_anim {
            if now - t0 >= 0.22 {
                self.exit_anim = None;
                self.close_book();
            }
        }
        // 阅读页纵向过伸松手回弹（下拉书签 / 上拉返回未达阈值）
        if let Some((sign, t0, from)) = self.stretch_back {
            let p = ((now - t0) / 0.16).clamp(0.0, 1.0) as f32;
            if p >= 1.0 {
                self.stretch_back = None;
                if sign < 0 {
                    self.v_drag = None;
                } else {
                    self.drag_down = None;
                }
            } else {
                let val = from * (1.0 - ease_out(p));
                if sign < 0 {
                    self.v_drag = Some(val);
                } else {
                    self.drag_down = Some(val);
                }
            }
        }
        // 自定义排版槽位改名 / 搜索框的输入法焦点
        let _ = &self.slot_edit;
        // 书架长按 300ms 拿起书格进入拖拽：移动后松手＝落位（换位 / 合并文件夹 / 放入文件夹），
        // 原地松手仍按旧行为进入编辑态。
        if !self.reading {
            if !self.input.down {
                self.shelf_ptr_inert = false;
            }
            // 按下后已明显移动（不再是长按）或已经抬手：清掉本次按压，避免松手后残留的
            // shelf_press 在鼠标轻移触发重绘时误触发长按拖拽。
            if self.shelf_press.is_some() {
                if !self.input.down || self.input.active_moved {
                    let edit_mode = (matches!(self.view, View::Shelf) && self.shelf_edit)
                        || (matches!(self.view, View::Folder(_)) && self.folder_edit);
                    if self.input.down && edit_mode {
                        // 编辑态按下书格后画圈：没有拖拽/滚动，画面不变，本次按住期间
                        // 不必再理会 CursorMoved 触发的重绘（否则高回报率鼠标把 CPU 打满）。
                        self.shelf_ptr_inert = true;
                    }
                    self.shelf_press = None;
                }
            } else if !self.input.down {
                self.shelf_ptr_inert = false;
            }
            if let Some(pr) = self.shelf_press.clone() {
                // 编辑态里也允许再次长按拖拽（菜单和拖动解耦，互不阻塞）
                let on_shelf = matches!(self.view, View::Shelf) && self.shelf_tab == 0;
                let on_folder = matches!(self.view, View::Folder(_));
                if now - pr.t0 >= 0.30 && !self.input.active_moved && (on_shelf || on_folder) && self.shelf_drag.is_none() {
                    // 长按已触发：这次抬指不算点击（不然松手立刻把刚选中的书取消 / 退出编辑）
                    self.shelf_lp_done = true;
                    self.shelf_press = None;
                    self.drag_slots.clear();
                    self.shelf_edit_bg = None;
                    // 松手 / 拖动解耦：一到 300ms 立刻弹出操作菜单（编辑顶栏 + 选中当前项），
                    // 不等抬指；手指继续移动仍可拖拽排序 / 合并，松手落位后菜单自动收起。
                    // 文件夹不可选中：长按文件夹只进入编辑态，不把文件夹记为选中项。
                    if on_shelf {
                        if !self.shelf_edit {
                            self.shelf_edit = true;
                            self.shelf_edit_at = now;
                            self.shelf_sel.clear();
                            if pr.folder.is_none() && !pr.path.as_os_str().is_empty() {
                                self.shelf_sel.insert(pr.path.clone());
                            }
                        }
                    } else if !self.folder_edit {
                        self.folder_edit = true;
                        self.folder_edit_at = now;
                        self.shelf_sel.clear();
                        if !pr.path.as_os_str().is_empty() {
                            self.shelf_sel.insert(pr.path.clone());
                        }
                    }
                    let cell = pr.cell;
                    self.shelf_drag_dwell = 0.0;
                    self.shelf_drag_dwell_key = None;
                    self.shelf_drag = Some(crate::app::ShelfDrag {
                        path: pr.path,
                        folder: pr.folder,
                        off_x: (pr.pos.x - cell.x).clamp(0.0, cell.w.max(1.0)),
                        off_y: (pr.pos.y - cell.y).clamp(0.0, cell.h.max(1.0)),
                        w: cell.w,
                        h: cell.h,
                        lift: 0.0,
                        x: cell.x,
                        y: cell.y,
                        start_x: cell.x,
                        start_y: cell.y,
                        moved: false,
                        start: now,
                    });
                    self.redraw();
                }
            }
        } else {
            self.shelf_press = None;
            self.shelf_drag = None;
        }
        // 目录树长按 450ms 折叠 / 展开（有子项的目录行）：按住不动才触发，
        // 拖动 / 关闭抽屉即取消；松手那一下由 draw_toc_list 跳过点击跳转。
        if let Some(pr) = self.toc_press.clone() {
            if !self.sidebar || !self.input.down || self.input.active_moved {
                self.toc_press = None;
            } else if now - pr.t0 >= 0.45 {
                self.toc_press = None;
                self.toc_lp_done = true;
                if !self.settings.toc_collapsed.remove(&pr.key) {
                    self.settings.toc_collapsed.insert(pr.key);
                }
                self.queue_settings_save();
                self.redraw();
            }
        }
        // 退出书架/切换页面时清理无关浮层
        if !self.reading {
            self.show_panel = false;
            self.sidebar = false;
            self.press = None;
        }
    }

    /// 设置页 / 阅读设置面板当前应显示的界面缩放值（连续点 +/− 时先显示待应用值）。
    pub fn ui_scale_shown(&self) -> f32 {
        self.ui_scale_pending
            .unwrap_or(self.settings.ui_scale)
            .clamp(crate::settings::UI_SCALE_MIN, crate::settings::UI_SCALE_MAX)
    }

    pub fn queue_ui_scale(&mut self, nv: f32) {
        let nv = nv.clamp(crate::settings::UI_SCALE_MIN, crate::settings::UI_SCALE_MAX);
        self.ui_scale_pending = Some(nv);
        self.ui_scale_pending_at = self.time;
        self.redraw();
    }

    /// 把防抖后的界面缩放真正落到设置并保存；返回是否改了 scale。
    pub fn apply_pending_ui_scale(&mut self) -> bool {
        let Some(nv) = self.ui_scale_pending.take() else {
            return false;
        };
        let nv = nv.clamp(crate::settings::UI_SCALE_MIN, crate::settings::UI_SCALE_MAX);
        if (nv - self.settings.ui_scale).abs() > 1e-4 {
            self.settings.ui_scale = nv;
            self.queue_settings_save();
            self.redraw();
            true
        } else {
            false
        }
    }

    /// 是否还需要下一帧（驱动动画 / 轮询）。
    pub fn needs_frame(&self) -> bool {
        if self.typo_dirty {
            return true;
        }
        // 封面后台解码：窗口缩放防抖期需要连续帧重排；解码结果到货不再直接驱动 60fps，
        // 改由 about_to_wait 限频重绘（~50ms 一次），避免书架首屏/切页时后台解码把整屏重绘拉满。
        if self.covers_visible() && self.covers_resizing() {
            return true;
        }
        if (self.bars_t - if self.bars_shown { 1.0 } else { 0.0 }).abs() > 0.002 {
            return true;
        }
        if self.panel_slide_anim || (self.panel_swipe_on && self.panel_swipe_axis == 2) {
            return true;
        }
        if (self.panel_t - if self.show_panel { 1.0 } else { 0.0 }).abs() > 0.002 {
            return true;
        }
        if (self.sidebar_t - if self.sidebar { 1.0 } else { 0.0 }).abs() > 0.002 || self.sidebar_anim || self.tab_ind_t0 >= 0.0 {
            return true;
        }
        // 侧边栏滚动条：0.5 秒无活动后 0.2 秒渐隐期间需要连续帧
        if self.sidebar && self.now() - self.drawer_sb_t < 0.8 {
            return true;
        }
        if self.turn.is_some() || self.exit_anim.is_some() || self.stretch_back.is_some() {
            return true;
        }
        if self.quit_at.is_some() && !self.quit {
            return true;
        }
        if self.show_search && self.search_dirty {
            return true;
        }
        if self.shelf_over_anim || self.folder_over_anim || self.seek_drag.is_some() {
            return true;
        }
        if self.borderless_hold.is_some() {
            return true;
        }
        if matches!(self.view, View::Shelf)
            && self.shelf_tab == 0
            && self.shelf_drag.is_none()
            && (self.shelf_scroll - self.shelf_scroll_target).abs() > 0.05
        {
            return true;
        }
        // 全书页码还在后台统计：继续要帧，页脚「x/y」才能从「x/…」更新成总数。
        // 统计刚在绘制阶段完成（pages_pending 已变 false）但还没写进 pages_memo 时也要再补一帧：
        // 否则停在静止画面不再进 ui_tick，pages.txt 没保存，下次开书又会重新统计。
        if self.reading {
            if let Some(r) = &self.reader {
                if r.pages_pending() {
                    return true;
                }
                if self.pages_memo.get(&self.cur_key, &r.pages_cache_sig()).is_none() {
                    return true;
                }
            }
        }
        // 跟手翻页：拖动中 / 松手补完 / 邻页等待都由统一帧节拍驱动，
        // 保证慢速拖动也稳定在显示器刷新率，不再依赖指针事件节拍。
        if self.drag_turn.is_some() {
            return true;
        }
        if let Some((_, t)) = &self.toast {
            // 只在淡入（0~0.15s）和淡出末尾 0.35s 阶段连续补帧；
            // 中间完全不透明保持静止，不再 60fps 重绘整屏（由 about_to_wait 定时唤醒开始淡出）。
            let e = self.time - *t;
            let fade_start = self.toast_dur - 0.35;
            if e < 0.15 || (e > fade_start && e < self.toast_dur + 0.1) {
                return true;
            }
        }
        if let Some((_, t, _)) = &self.aside {
            if self.time - *t < 0.25 {
                return true;
            }
        }
        // 按住画布期间（长按图片放大 / 长按选词）必须持续补帧，否则静止按住时没有输入事件，
        // 长按计时永远不会触发（旧 egui 用 request_repaint_after(30ms) 解决）。
        if let Some(pr) = &self.press {
            if self.time - pr.t0 < 0.45 {
                return true;
            }
        }
        // 按住输入框期间补帧：长按 0.45s 触发「全选 + 复制浮窗」需要持续帧推进计时。
        if self.input.down && (self.time - self.input.press_time) < 0.55 {
            let editing = self.folder_rename_focus || self.search_focus
                || self.note_focus || self.slot_focus.is_some_and(|(_, f)| f);
            if editing {
                return true;
            }
        }
        if let Some(pr) = &self.shelf_press {
            if self.time - pr.t0 < 0.45 {
                return true;
            }
        }
        // 侧边栏书签 / 笔记行按住期间补帧：长按 0.45s 弹出删除菜单需要帧推进计时。
        if self.sidebar && self.input.down && (self.time - self.input.press_time) < 0.55 {
            return true;
        }
        if let Some(pr) = &self.toc_press {
            if self.time - pr.t0 < 0.45 {
                return true;
            }
        }
        // 拖拽中不再无条件 60fps 空转：只在拿起动画、槽位挤出动画、或停在目标上计满 1 秒
        // 切换意图这几件事需要连续帧；静止按住 / 画圈的指针移动由 CursorMoved 节流驱动重绘。
        if let Some(d) = &self.shelf_drag {
            if d.lift < 1.0
                || self.drag_slots_anim
                || (self.shelf_drag_dwell_key.is_some() && self.shelf_drag_dwell < 1.0)
            {
                return true;
            }
        }
        if self.detail_anim {
            return true;
        }
        if let Some(imp) = &self.import {
            if imp.scanning || imp.importing {
                return true;
            }
        }
        // 只有「当前页还在等图」时才需要持续补帧；阅读器给邻页预载插图、
        // 返回书架/我的之后仍留在后台跑的任务，不应该驱动整屏 60fps 重绘。
        if self.reading && self.canvas_missing.is_some() {
            if let Some(r) = &self.renderer {
                if r.img_busy() {
                    return true;
                }
            }
        }
        false
    }

    // ---------------- 返回键 ----------------

    pub fn handle_back(&mut self) {
        // 优先关闭最上层的浮层。
        if self.zoom.is_some() {
            self.zoom = None;
            return;
        }
        if self.note_edit.is_some() {
            // 返回键等同于点浮窗外：自动保存并收起选区
            self.commit_note();
            return;
        }
        if self.menu.is_some() || self.note_peek.is_some() {
            self.menu = None;
            self.note_peek = None;
            return;
        }
        if self.aside.is_some() {
            self.aside = None;
            return;
        }
        if self.font_pick_open {
            self.font_pick_open = false;
            return;
        }
        if self.sidebar {
            self.sidebar = false;
            return;
        }
        if self.show_panel {
            self.show_panel = false;
            self.font_pick_open = false;
            self.typo_edit = false;
            self.theme_edit = false;
            self.seek_drag = None;
            return;
        }
        if self.show_search {
            self.show_search = false;
            self.search_focus = false;
            return;
        }
        if self.settings_open {
            if self.settings_sub != 0 {
                self.settings_sub = 0;
                self.slot_edit = None;
                self.settings_scroll = 0.0;
                return;
            }
            self.settings_open = false;
            if let Some(r) = &mut self.reader {
                r.sel = None;
                r.anchor = None;
            }
            return;
        }
        if self.reading {
            if self.bars_shown {
                self.bars_shown = false;
                self.show_panel = false;
                self.font_pick_open = false;
                self.typo_edit = false;
                self.theme_edit = false;
                self.seek_drag = None;
                self.seek_from = None;
                self.drag_down = None;
            } else {
                self.close_book();
            }
            return;
        }
        match self.view.clone() {
            View::Import => {
                self.view = View::Shelf;
                self.shelf_tap_guard = self.time + 0.38;
                self.import = None;
                // 详情 → 导入页返回书架：清掉残留的勾选与操作顶栏状态。
                self.shelf_edit = false;
                self.shelf_sel.clear();
                self.folder_edit = false;
                self.shelf_press = None;
                self.shelf_drag = None;
                self.drag_slots.clear();
                self.shelf_lp_done = false;
            }
            View::Settings => {
                if self.settings_sub == 2 {
                    // 数据备份页是从书架底部「设置」页直接点进来的：返回应回到该页，
                    // 而不是掉进「阅读设置」主页面，否则返回层级和操作预期都不对。
                    self.settings_sub = 0;
                    self.settings_scroll = 0.0;
                    self.view = View::Shelf;
                    self.shelf_tab = 1;
                    self.shelf_tap_guard = self.time + 0.38;
                    self.redraw();
                } else if self.settings_sub != 0 {
                    self.settings_sub = 0;
                    self.slot_edit = None;
                    self.settings_scroll = 0.0;
                    self.redraw();
                } else {
                    self.view = View::Shelf;
                    self.shelf_tap_guard = self.time + 0.38;
                    self.redraw();
                }
            }
            View::Detail(_) => {
                self.view = View::Shelf;
                self.shelf_tap_guard = self.time + 0.38;
                self.detail_swipe_on = false;
                self.detail_swipe_dx = 0.0;
                self.detail_anim = false;
                self.detail_anim_target = None;
                self.detail_bg = None;
            }
            View::MoveTo => {
                self.view = match self.move_back_folder.take() {
                    Some(n) => View::Folder(n),
                    None => {
                        self.shelf_tap_guard = self.time + 0.38;
                        View::Shelf
                    }
                };
            }
            View::Delete(_) | View::Sort => {
                self.view = View::Shelf;
                self.shelf_tap_guard = self.time + 0.38;
            }
            View::Folder(_) => {
                if self.folder_rename.is_some() {
                    self.folder_rename = None;
                    self.folder_rename_focus = false;
                } else if self.folder_edit {
                    // 选择操作栏只由顶栏 ✓ 解除，返回键不退出。
                } else {
                    self.view = View::Shelf;
                    self.shelf_tap_guard = self.time + 0.20;
                    self.folder_scroll = 0.0;
                    self.folder_over = 0.0;
                    self.folder_over_anim = false;
                    self.folder_bg = None;
                    self.folder_frame = None;
                }
            }
            View::Shelf => {
                if self.shelf_edit {
                    // 选择操作栏只由顶栏 ✓ 解除，返回键不退出。
                } else if self.shelf_tab == 1 {
                    self.shelf_tab = 0;
                    self.shelf_scroll = 0.0;
                    self.shelf_scroll_target = 0.0;
                    self.redraw();
                } else {
                    // 主书架根页面按 Home / Esc / 返回：第一次提示，2 秒内再按一次才退出程序；
                    // 两次之间留 0.25s 抖动保护，避免按键连发 / 误触直接关掉程序。
                    if self.quit_at.is_some() {
                        return;
                    }
                    let now = self.time;
                    if now >= self.exit_confirm_at + 0.25 && now <= self.exit_confirm_until {
                        self.quit_at = Some(now + 0.12);
                        self.toast("正在退出…");
                    } else {
                        self.exit_confirm_at = now;
                        self.exit_confirm_until = now + 2.0;
                        self.toast("再按一次退出程序");
                    }
                    self.redraw();
                }
            }
        }
    }

    // ---------------- 总入口 ----------------

    pub fn build_ui(&mut self, ui: &mut Ui) {
        // 返回键：paint() 把 input 挪走后这里的 self.input 是空的，统一改在 ui.input 上读。
        if ui.input.back {
            self.handle_back();
        }
        let th = self.settings.theme();
        let st = Style::from_theme(&th);
        if self.reading && self.reader.is_some() {
            if self.zoom.is_some() {
                self.draw_zoom(ui, &st);
            } else if self.settings_open && !self.sidebar && self.sidebar_t <= 0.001 {
                self.draw_settings(ui, &th, &st, true);
            } else {
                self.draw_reader(ui, &th, &st);
            }
        } else {
            match self.view.clone() {
                View::Shelf => self.draw_shelf(ui, &st),
                View::Import => self.draw_import(ui, &st),
                View::Settings => self.draw_settings(ui, &th, &st, false),
                View::Detail(p) => self.draw_detail(ui, &st, &p),
                View::Delete(p) => self.draw_delete(ui, &st, &p),
                View::Sort => self.draw_sort(ui, &st),
                View::MoveTo => self.draw_move_to(ui, &st),
                View::Folder(name) => self.draw_folder_page(ui, &st, &name),
            }
        }
        self.draw_drawer_del_menu(ui, &st);
        self.draw_text_sel_menu(ui, &st);
        self.draw_toast(ui, &st);
        // 桌面端无标题栏：画一条可见的细边框（四边/四角可拖动缩放；顶栏中间空白可拖窗，不加任何顶部移动条）
        #[cfg(not(target_os = "android"))]
        if self.settings.borderless {
            ui.stroke_round_rect(
                Rect::new(0.5, 0.5, (ui.w - 1.0).max(1.0), (ui.h - 1.0).max(1.0)),
                0.0,
                1.0,
                Color::rgba(110, 110, 112, 150),
            );
        }
    }

    /// 长按输入框默认全选并弹出「复制 / 全选」浮窗。`(x, y)` 为浮窗左上角（UI 点）。
    pub fn open_text_sel(&mut self, text: Option<String>, x: f32, y: f32) {
        if let Some(t) = text {
            if !t.is_empty() {
                self.text_sel_menu = Some((t, x, y, self.time));
            }
        }
    }

    /// 拖动选区柄后同步浮窗要复制的文本为当前选区；选区被清空时一并收起浮窗。
    pub fn sync_text_sel(&mut self, selected: Option<String>) {
        match selected {
            Some(s) => {
                if let Some((text, _, _, _)) = &mut self.text_sel_menu {
                    *text = s;
                }
            }
            None => self.text_sel_menu = None,
        }
    }

    /// 绘制侧边栏书签 / 笔记行长按弹出的「删除」菜单，点外部收起。
    fn draw_drawer_del_menu(&mut self, ui: &mut Ui, st: &Style) {
        let _ = st;
        let Some(menu) = self.drawer_del_menu.clone() else { return };
        let (x, y, t0) = match &menu {
            DrawerDelMenu::Mark { x, y, t0, .. } | DrawerDelMenu::Note { x, y, t0, .. } => (*x, *y, *t0),
        };
        let w = 92.0;
        let h = 40.0;
        let mx = x.clamp(8.0, (ui.w - w - 8.0).max(8.0));
        let my = y.clamp(8.0, (ui.h - h - 8.0).max(8.0));
        let r = Rect::new(mx, my, w, h);
        let outside = ui.hit(wid("drawer_del_out", 0), Rect::new(0.0, 0.0, ui.w, ui.h));
        ui.fill_round_rect(Rect::new(r.x + 2.0, r.y + 3.0, w, h), 8.0, Color::rgba(0, 0, 0, 48));
        ui.fill_round_rect(r, 8.0, Color::white());
        let del = ui.text_button(
            wid("drawer_del_btn", 0),
            r,
            "删除",
            Color::rgb(0xE8, 0x55, 0x4D),
            Color::rgba(0, 0, 0, 10),
            14.0,
            false,
        );
        if del {
            match menu {
                DrawerDelMenu::Mark { key, ch, off, .. } => {
                    self.marks.remove(&key, ch, off);
                    self.toast("已删除书签");
                }
                DrawerDelMenu::Note { key, ch, start, end, .. } => {
                    self.notes.remove(&key, ch, start, end);
                    self.invalidate_canvas();
                    self.toast("已删除笔记");
                }
            }
            self.drawer_del_menu = None;
            self.redraw();
        } else if outside.clicked && self.time - t0 > 0.15 {
            self.drawer_del_menu = None;
        }
    }

    /// 绘制长按文字选区浮窗（仅「复制」），点外部收起。
    fn draw_text_sel_menu(&mut self, ui: &mut Ui, st: &Style) {
        let Some((text, x, y, t0)) = self.text_sel_menu.clone() else { return };
        let w = 84.0;
        let mx = x.clamp(8.0, (ui.w - w - 8.0).max(8.0));
        let my = y.clamp(8.0, (ui.h - 40.0).max(8.0));
        let menu = Rect::new(mx, my, w, 38.0);
        let outside = ui.hit(wid("text_sel_out", 0), Rect::new(0.0, 0.0, ui.w, ui.h));
        ui.fill_round_rect(Rect::new(menu.x + 2.0, menu.y + 3.0, menu.w, menu.h), 8.0, Color::rgba(0, 0, 0, 48));
        ui.fill_round_rect(menu, 8.0, Color::white());
        let copy = ui.text_button(wid("text_sel_copy", 0), menu, "复制", st.text, Color::rgba(0x65, 0xA7, 0xFF, 36), 14.0, false);
        if copy {
            self.clip_set(&text);
            self.toast("已复制");
            self.text_sel_menu = None;
        } else if outside.clicked && self.time - t0 > 0.15 {
            self.text_sel_menu = None;
        }
    }

    // ---------------- 共享组件 ----------------

    /// 参考阅读器顶栏：56dp、左侧返回 48dp、标题 18sp、右侧动作图标 48dp。
    /// 返回被点击的右侧图标（下标 0 起）。
    pub fn top_bar(
        &mut self,
        ui: &mut Ui,
        title: &str,
        bg: Color,
        fg: Color,
        icons: &[Icon],
    ) -> Option<usize> {
        let w = ui.w;
        let r = Rect::new(0.0, 0.0, w, TOP_H);
        ui.fill_rect(r, bg);
        let back = Rect::new(0.0, 0.0, 48.0, TOP_H);
        if ui.icon_button(wid("top_back", 0), back, Icon::Back, fg, 22.0) {
            self.handle_back();
        }
        let mut hit = None;
        let mut right = w;
        for (i, ic) in icons.iter().enumerate() {
            let br = Rect::new(right - 48.0, 0.0, 48.0, TOP_H);
            if ui.icon_button(wid("top_act", i as i64), br, *ic, fg, 22.0) {
                hit = Some(i);
            }
            right -= 48.0;
        }
        // 标题居中，左右各给 48dp 让位
        let max_w = (w - 48.0 * 2.0 - (icons.len() as f32) * 48.0).max(80.0);
        let shown = ui.fit_text(title, max_w, 18.0, true);
        ui.text_center(&shown, w * 0.5, TOP_H * 0.5, 18.0, fg, true);
        hit
    }

    /// 不带返回键的顶栏（书架 / 我的 根页面用）。
    pub fn root_bar(
        &mut self,
        ui: &mut Ui,
        title: &str,
        bg: Color,
        fg: Color,
        icons: &[Icon],
    ) -> Option<usize> {
        let w = ui.w;
        let r = Rect::new(0.0, 0.0, w, TOP_H);
        ui.fill_rect(r, bg);
        let mut hit = None;
        let mut right = w;
        for (i, ic) in icons.iter().enumerate() {
            let br = Rect::new(right - 48.0, 0.0, 48.0, TOP_H);
            if ui.icon_button(wid("root_act", i as i64), br, *ic, fg, 22.0) {
                hit = Some(i);
            }
            right -= 48.0;
        }
        ui.text_left(title, 16.0, TOP_H * 0.5, 20.0, fg, true);
        hit
    }

    pub fn draw_toast(&mut self, ui: &mut Ui, _st: &Style) {
        // 错误提示（持久，点一下消失）
        if let Some(err) = self.error.clone() {
            let w = (ui.w - 32.0).max(120.0);
            let h = 56.0;
            let r = Rect::new(16.0, ui.h - 120.0 - h, w, h);
            ui.fill_round_rect(r, 10.0, Color::rgba(40, 40, 44, 240));
            let shown = ui.fit_text(&err, w - 24.0, 14.0, false);
            ui.text_left(&shown, r.x + 12.0, r.cy(), 14.0, Color::white(), false);
            if ui.hit(wid("err_hit", 0), r).clicked {
                self.error = None;
            }
            return;
        }
        if let Some((msg, t)) = self.toast.clone() {
            let dur = self.toast_dur;
            let elapsed = self.time - t;
            if elapsed > dur {
                self.toast = None;
                return;
            }
            let a = if elapsed < 0.15 {
                (elapsed / 0.15) as f32
            } else if elapsed > dur - 0.35 {
                ((dur - elapsed) / 0.35).clamp(0.0, 1.0) as f32
            } else {
                1.0
            };
            let tw = ui.text_w(&msg, 14.0, false);
            let w = (tw + 32.0).min(ui.w - 32.0);
            let r = Rect::new((ui.w - w) * 0.5, ui.h - 130.0, w, 38.0);
            ui.fill_round_rect(r, 19.0, Color::rgba(30, 30, 34, (215.0 * a) as u8));
            let shown = ui.fit_text(&msg, w - 24.0, 14.0, false);
            ui.text_left_a(&shown, r.x + 16.0, r.cy(), 14.0, Color::white(), false, a);
        }
    }

    /// 列表拖动滚动：整片列表区域都能起手拖（包括按在行 / 按钮上）。
    /// 子控件后注册会抢走按压归属，`ui.drag_scroll` 的 `resp.dragging` 在行上永远不成立，
    /// 所以这里改成看指针：按下点落在列表里且已开始拖动，就按指针位移滚；滚轮照常。
    pub(crate) fn list_scroll(&mut self, ui: &Ui, body: Rect, content_h: f32, scroll: &mut f32) {
        let max = (content_h - body.h).max(0.0);
        let inh = &*ui.input;
        let in_body = |p: Pos| {
            p.y >= body.y - 4.0 && p.y <= body.bottom() + 4.0 && p.x >= body.x - 28.0 && p.x <= body.right() + 28.0
        };
        if inh.down && inh.active_moved && in_body(inh.press_pos) {
            *scroll -= inh.move_delta.1;
        }
        if body.contains(inh.ptr) && inh.scroll.abs() > 0.01 {
            *scroll -= inh.scroll;
        }
        *scroll = scroll.clamp(0.0, max);
    }

    /// 侧边栏列表滚动条：右侧一条细线轨道 + 半透明胶囊滑块。
    /// 内容滚动或指针悬停在滑轨附近时出现，0.5 秒无活动后 0.2 秒渐隐；滑块可拖动。
    /// 必须在列表内容（行 hit）之后调用：按压归属按「后画在上层」结算，
    /// 滑块起手不会误触列表行。返回拖动产生的新滚动量。
    pub(crate) fn drawer_scrollbar(
        &mut self,
        ui: &mut Ui,
        body: Rect,
        content_h: f32,
        scroll: f32,
        dark: bool,
    ) -> Option<f32> {
        let max = (content_h - body.h).max(0.0);
        if max <= 0.5 {
            self.drawer_sb_drag = None;
            self.drawer_sb_last = scroll;
            self.drawer_sb_band = None;
            return None;
        }
        // 命中区比画出来的轨道宽：细线难按，按在滑轨附近就能拖。
        let band = Rect::new(body.right() - 20.0, body.y, 26.0, body.h);
        self.drawer_sb_band = Some(band);
        let resp = ui.hit(wid("drawer_sb", 0), band);
        let thumb_h = (body.h * body.h / content_h).clamp(36.0, body.h);
        let travel = (body.h - thumb_h).max(1.0);

        // 活动检测：内容滚动 / 指针在滑轨附近移动 / 拖动中才点亮并续期。
        // 注意不能只看 resp.hover：指针静止停在滑轨附近时会每帧续期导致永不隐藏。
        let moved = ui.input.move_delta.0.abs() + ui.input.move_delta.1.abs() > 0.01;
        let scrolled = (scroll - self.drawer_sb_last).abs() > 0.5;
        if scrolled || (resp.hover && moved) || self.drawer_sb_drag.is_some() {
            self.drawer_sb_t = self.time;
        }
        self.drawer_sb_last = scroll;

        let mut out = None;
        if let Some(d) = &mut self.drawer_sb_drag {
            // 拖动中：滑块顶部跟随指针（减去起手偏移），绝对定位覆盖 list_scroll 的增量滚动。
            let ty = ui.input.ptr.y - d.grab_dy;
            let t = ((ty - body.y) / travel).clamp(0.0, 1.0);
            out = Some(t * max);
            if !ui.input.down {
                self.drawer_sb_drag = None;
            }
        } else if ui.input.press_started && band.contains(ui.input.press_pos) {
            // 起手：按在滑块上记录偏移；按在滑轨其它位置则滑块中心直接跳到按压点。
            let thumb_y0 = body.y + scroll.clamp(0.0, max) / max * travel;
            let grab_dy = if ui.input.press_pos.y >= thumb_y0 - 6.0
                && ui.input.press_pos.y <= thumb_y0 + thumb_h + 6.0
            {
                (ui.input.press_pos.y - thumb_y0).clamp(0.0, thumb_h)
            } else {
                thumb_h * 0.5
            };
            self.drawer_sb_drag = Some(DrawerSbDrag { grab_dy, body, content_h });
            let t = ((ui.input.press_pos.y - grab_dy - body.y) / travel).clamp(0.0, 1.0);
            out = Some(t * max);
        }
        let draw_scroll = out.unwrap_or(scroll);
        if let Some(ns) = out {
            self.drawer_sb_t = self.time;
            self.drawer_sb_last = ns;
        }

        // 显示透明度：0.5 秒无活动后开始 0.2 秒渐隐；仅拖动中恒显（悬停静止也会随时间隐藏）。
        let elapsed = self.time - self.drawer_sb_t;
        let vis = if self.drawer_sb_drag.is_some() || elapsed <= 0.5 {
            1.0
        } else {
            ((0.7 - elapsed) / 0.2).clamp(0.0, 1.0)
        };
        if vis <= 0.01 {
            return out;
        }
        let (tr, tg, tb) = if dark { (0x6D, 0x7D, 0x85) } else { (0xA8, 0xA1, 0x8F) };
        // 轨道：一条细线（日间米黄背景上稍加深，保证能看见）。
        let tx = body.right() - 7.0;
        ui.fill_rect(
            Rect::new(tx - 1.0, body.y + 2.0, 2.0, (body.h - 4.0).max(1.0)),
            Color::rgba(tr, tg, tb, (135.0 * vis) as u8),
        );
        // 滑块：胶囊微透明（约 95%），能隐约透出轨道线；CPU 混合面积很小，无性能影响。
        let thumb_y = body.y + draw_scroll.clamp(0.0, max) / max * travel;
        ui.fill_round_rect(
            Rect::new(tx - 3.5, thumb_y, 7.0, thumb_h),
            3.5,
            Color::rgba(tr, tg, tb, (242.0 * vis) as u8),
        );
        out
    }

    /// 通用全屏页面底 + 滚动辅助。
    pub fn screen_bg(&self, ui: &mut Ui, st: &Style) {
        ui.fill(ui.fill_color(st));
    }
}

/// 供 `Ui` 取底色的扩展（避免在调用点重复 `Color::rgb(...)`）。
pub trait UiFillExt {
    fn fill_color(&self, st: &Style) -> Color;
}

impl UiFillExt for Ui<'_> {
    fn fill_color(&self, st: &Style) -> Color {
        // 页面底统一取比面板稍亮的底色：日间白 / 夜间近黑。
        if st.panel.r() < 80 && st.panel.g() < 80 {
            Color::rgb(18, 18, 20)
        } else {
            Color::rgb(246, 247, 248)
        }
    }
}

/// 标签页（顶部分段）的公共外观参数。
pub fn tab_row(
    ui: &mut Ui,
    id_name: &str,
    r: Rect,
    labels: &[&str],
    sel: usize,
    st: &Style,
) -> Option<usize> {
    let n = labels.len().max(1) as f32;
    let tw = r.w / n;
    let mut out = None;
    for (i, label) in labels.iter().enumerate() {
        let cr = Rect::new(r.x + i as f32 * tw, r.y, tw, r.h);
        let resp = ui.hit(wid(id_name, i as i64), cr);
        let col = if i == sel { st.accent } else { st.text };
        ui.text_center(label, cr.cx(), cr.cy() - 4.0, 15.0, col, i == sel);
        if i == sel {
            let uw = ui.text_w(label, 15.0, true).min(tw - 24.0);
            ui.fill_round_rect(
                Rect::new(cr.cx() - uw * 0.5, r.bottom() - 6.0, uw, 3.0),
                1.5,
                st.accent,
            );
        }
        if resp.clicked {
            out = Some(i);
        }
    }
    out
}

/// 列表行：左侧标题 / 副标题，右侧控件区；整行可点返回点击事件。
pub fn list_row(ui: &mut Ui, id: u64, r: Rect, title: &str, sub: &str, st: &Style) -> bool {
    let resp = ui.hit(id, r);
    if resp.down {
        ui.fill_rect(r, st.press);
    }
    ui.text_left(title, r.x + 16.0, if sub.is_empty() { r.cy() } else { r.y + 20.0 }, 15.0, st.text, false);
    if !sub.is_empty() {
        let shown = ui.fit_text(sub, r.w - 32.0, 12.0, false);
        ui.text_left(&shown, r.x + 16.0, r.y + 40.0, 12.0, st.dim, false);
    }
    ui.fill_rect(Rect::new(r.x + 16.0, r.bottom() - 0.5, r.w - 16.0, 0.5), st.line);
    resp.clicked
}

/// 取一本书的章节数 / 元信息（详情页用）。
pub fn book_info(path: &std::path::Path) -> Option<Book> {
    Book::open(path).ok()
}

/// 章节书签列表（当前书的）。
pub fn book_marks(app: &App) -> Vec<Bookmark> {
    app.marks.list(&app.cur_key).to_vec()
}

/// 划线列表（当前书的）。
pub fn book_highlights(app: &App) -> Vec<Highlight> {
    app.notes.list(&app.cur_key).to_vec()
}

/// 在屏幕内夹住一个矩形（x 方向 / y 方向）。
pub fn clamp_rect(r: Rect, w: f32, h: f32) -> Rect {
    Rect::new(
        r.x.clamp(0.0, (w - r.w).max(0.0)),
        r.y.clamp(0.0, (h - r.h).max(0.0)),
        r.w,
        r.h,
    )
}

/// 仅用于类型提示：让 `Pos` 在这个模块里被用到（工具函数签名一致）。
pub fn within(r: Rect, p: Pos) -> bool {
    r.contains(p)
}

/// 小号「已选」圆形勾选标记。
pub fn check_mark(ui: &mut Ui, cx: f32, cy: f32, on: bool, accent: Color) {
    let r = 11.0;
    if on {
        ui.fill_circle(cx, cy, r, accent);
        ui.icon(Icon::Check, cx, cy, 14.0, Color::white(), 2.0);
    } else {
        ui.stroke_circle(cx, cy, r - 0.8, 1.6, Color::rgba(140, 140, 146, 220));
    }
}

/// 让 `glyph` 被引用（字体度量在阅读页用）。
pub fn _glyph_ref(_: &glyph::Fonts) {}