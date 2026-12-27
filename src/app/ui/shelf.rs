//! 书架：参考阅读器式顶栏（纯图标）+ 直角封面网格（默认 3 列、2dp 间距、183:260 封面、
//! 占位书名最多两行、底部进度条）+ 编辑模式（长按 300ms）+ 底部导航（书架 / 我的），
//! 以及「我的」、书籍详情、移除确认、排序方式这几个整屏页面。

use super::{book_title, human_size, wid, ACCENT, NAV_H, SHELF_BLUE, TOP_H};
use crate::ui::Pos;
use crate::app::{App, ShelfDrag, ShelfPress, View};
use crate::library::{Entry, SortMode};
use crate::ui::{Color, Icon, Rect, Style, Ui};
use std::path::PathBuf;
use std::sync::Arc;

/// 网格四边内边距与横纵间距都强制为 2dp。
const GRID_PAD: f32 = 2.0;
const GRID_GAP: f32 = 2.0;
/// 文件夹页顶部暗色区高度：文件夹名贴在内容区上方（参考阅读器样式位置），点暗色区其它地方返回书架。
pub(crate) const FOLDER_HEADER_H: f32 = 88.0;
/// 封面在格子里的留白：左右各 10dp、上 12dp、下 10dp。
const COVER_SIDE: f32 = 10.0;
const COVER_TOP: f32 = 12.0;
const COVER_BOTTOM: f32 = 10.0;
/// 参考阅读器封面标准比例 183:260。
const COVER_RATIO: f32 = 260.0 / 183.0;
/// 书架内容区底色 `bookshelf_all_bg`。
const SHELF_BG: Color = Color::rgb(0xFC, 0xFC, 0xFC);
/// 无封面占位底色。
const COVER_PH: Color = Color::rgb(0xE5, 0xE4, 0xE0);
/// 底部导航未选中色 `color_home_font_select`。
const NAV_OFF: Color = Color::rgb(0xBB, 0xBB, 0xBB);

/// 书架网格几何：列数由「我的 → 书架列数」指定（默认 3 列，2..=6），格子宽由剩余宽度均分。
pub(crate) struct ShelfGrid {
    pub cols: usize,
    pub cell_w: f32,
    pub cell_h: f32,
    pub cover_w: f32,
    pub cover_h: f32,
}

pub(crate) fn shelf_grid(w: f32, cols: usize) -> ShelfGrid {
    use crate::settings::{SHELF_COLS_MAX, SHELF_COLS_MIN};
    let cols = cols.clamp(SHELF_COLS_MIN as usize, SHELF_COLS_MAX as usize);
    let cell_w = (w - GRID_PAD * 2.0 - GRID_GAP * (cols as f32 - 1.0)) / cols as f32;
    let cover_w = cell_w - COVER_SIDE * 2.0;
    let cover_h = cover_w * COVER_RATIO;
    ShelfGrid {
        cols,
        cell_w,
        cell_h: cover_h + COVER_TOP + COVER_BOTTOM,
        cover_w,
        cover_h,
    }
}

fn entry_key(e: &Entry) -> String {
    if e.id.is_empty() {
        e.path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default()
    } else {
        e.id.clone()
    }
}

/// 书名最多两行、居中：超出两行时末行结尾加省略号。
pub(crate) fn title_two_lines(ui: &Ui, title: &str, max_w: f32, px: f32) -> Vec<String> {
    let mut lines = ui.wrap_text(title, max_w, px, false);
    if lines.len() > 2 {
        lines.truncate(2);
        if let Some(last) = lines.last_mut() {
            let mut cut = last.clone();
            while cut.chars().count() > 1 && ui.text_w(&format!("{cut}…"), px, false) > max_w {
                cut.pop();
            }
            *last = format!("{cut}…");
        }
    }
    lines
}

impl App {
    /// 取一本书的封面位图：按实际显示盒子的**物理像素**等比解码（contain，保持母版原始宽高比，
    /// 返回的 `Pic` 尺寸就是屏幕要画的物理像素尺寸，书架绘制时走 1:1 memcpy 不再每帧缩放）。
    pub fn cover_pic(&mut self, e: &Entry, need_w: f32, need_h: f32) -> Option<Arc<crate::ui::Pic>> {
        let scale = self.density * self.settings.ui_scale.clamp(0.5, 3.0);
        let tw = ((need_w.max(1.0) * scale).round()).max(1.0) as u32;
        let th = ((need_h.max(1.0) * scale).round()).max(1.0) as u32;
        let prefix = format!("{}@", e.path.to_string_lossy());
        let key = format!("{prefix}{tw}x{th}");
        if let Some(hit) = self.covers.get(&key) {
            return hit;
        }
        // 目标尺寸还没解码好：先用同书已有缓存尺寸顶替（`draw_pic` 临时等比缩放显示），
        // 并把目标尺寸交给后台线程解码；UI 线程绝不读盘 / 解 WebP / 开 EPUB 提封面。
        let fallback = self.covers.get_any(&prefix, tw, th);
        if self.covers_resizing() {
            // 窗口正在拖动缩放：中间尺寸不逐帧解码，等尺寸稳定后一次性解最终尺寸
            return fallback;
        }
        self.schedule_cover(e, need_w, need_h);
        fallback
    }

    /// 只认目标尺寸的精确命中（不拿同书的小缩略图顶替）：文件夹页用它。
    /// 小缩略图临时放大再换成整尺寸图时，边界/清晰度会变一下；等整尺寸解好直接按最终尺寸出现，避免「抖一下」。
    pub fn cover_pic_exact(&mut self, e: &Entry, need_w: f32, need_h: f32) -> Option<Arc<crate::ui::Pic>> {
        let scale = self.density * self.settings.ui_scale.clamp(0.5, 3.0);
        let tw = ((need_w.max(1.0) * scale).round()).max(1.0) as u32;
        let th = ((need_h.max(1.0) * scale).round()).max(1.0) as u32;
        let key = format!("{}@{tw}x{th}", e.path.to_string_lossy());
        if let Some(hit) = self.covers.get(&key) {
            return hit;
        }
        if !self.covers_resizing() {
            self.schedule_cover(e, need_w, need_h);
        }
        None
    }

    /// 精确命中且已确认「这本书确实没有封面」（缓存里是 Some(None)）。
    /// 与「还在后台解码」区分：后者不画整块占位底，避免灰块先铺满盒子、真封面到达后又缩窄，
    /// 冷启动打开文件夹时看起来像封面在放大缩小 / 位移。
    fn cover_confirmed_missing(&self, e: &Entry, need_w: f32, need_h: f32) -> bool {
        let scale = self.density * self.settings.ui_scale.clamp(0.5, 3.0);
        let tw = ((need_w.max(1.0) * scale).round()).max(1.0) as u32;
        let th = ((need_h.max(1.0) * scale).round()).max(1.0) as u32;
        let key = format!("{}@{tw}x{th}", e.path.to_string_lossy());
        matches!(self.covers.get(&key), Some(None))
    }

    /// 把某本书的目标尺寸封面投给后台线程（缓存文件缺失时后台补提取，已缓存/已排队跳过）。
    pub fn schedule_cover(&self, e: &Entry, need_w: f32, need_h: f32) {
        if self.covers_resizing() {
            return;
        }
        let scale = self.density * self.settings.ui_scale.clamp(0.5, 3.0);
        let tw = ((need_w.max(1.0) * scale).round()).max(1.0) as u32;
        let th = ((need_h.max(1.0) * scale).round()).max(1.0) as u32;
        let key = format!("{}@{tw}x{th}", e.path.to_string_lossy());
        // 已缓存/已排队时直接返回：不每帧重复查封面索引表、拼路径。
        if !self.covers.needs(&key) {
            return;
        }
        let file = crate::library::cover_file(&e.path);
        self.covers.schedule(key, &file, &e.path, tw, th);
    }

    // ---------------- 书架 / 我的 ----------------

    /// 画静态书架背景：临时清空输入事件调用 `draw_shelf`，保证底图不响应手势、不改任何滚动状态
    /// （文件夹页透出的压暗书架背景用，避免和文件夹自己的滚动 / 过伸抢同一份触摸）。
    fn draw_shelf_static(&mut self, ui: &mut Ui, st: &Style) {
        let saved = std::mem::take(ui.input);
        // 底层书架不能消费文件夹页的拖拽 / 长按状态，也不能改主书架的过伸回弹
        let drag = self.shelf_drag.take();
        let press = self.shelf_press.take();
        let (over, over_from, over_anim, over_t0) = (self.shelf_over, self.shelf_over_from, self.shelf_over_anim, self.shelf_over_t0);
        let lp_done = self.shelf_lp_done;
        self.draw_shelf(ui, st);
        *ui.input = saved;
        self.shelf_drag = drag;
        self.shelf_press = press;
        self.shelf_over = over;
        self.shelf_over_from = over_from;
        self.shelf_over_anim = over_anim;
        self.shelf_over_t0 = over_t0;
        self.shelf_lp_done = lp_done;
    }

    /// 拖拽挤出位置：根据源格与目标格，更新每个条目滑向目标槽位的动画（相对网格内容原点）。
    fn update_drag_slots(
        &mut self,
        n: usize,
        src: Option<usize>,
        to: Option<usize>,
        cols: usize,
        cell_w: f32,
        cell_h: f32,
        dt: f32,
    ) {
        let gx = cell_w + GRID_GAP;
        let gy = cell_h + GRID_GAP;
        if self.drag_slots.len() != n {
            self.drag_slots = (0..n)
                .map(|i| {
                    let x = (i % cols.max(1)) as f32 * gx;
                    let y = (i / cols.max(1)) as f32 * gy;
                    (x, y, x, y)
                })
                .collect();
        }
        let k = 1.0 - (-dt.clamp(0.0, 0.05) * 22.0).exp();
        for i in 0..n {
            let mut slot = i;
            if let (Some(s), Some(t)) = (src, to) {
                if i != s {
                    if s < t && i > s && i <= t {
                        slot = i - 1;
                    } else if s > t && i >= t && i < s {
                        slot = i + 1;
                    }
                }
            }
            let tx = (slot % cols.max(1)) as f32 * gx;
            let ty = (slot / cols.max(1)) as f32 * gy;
            let c = &mut self.drag_slots[i];
            c.2 = tx;
            c.3 = ty;
            c.0 += (tx - c.0) * k;
            c.1 += (ty - c.1) * k;
            if (c.0 - tx).abs() < 0.25 {
                c.0 = tx;
            }
            if (c.1 - ty).abs() < 0.25 {
                c.1 = ty;
            }
        }
        self.drag_slots_anim = self
            .drag_slots
            .iter()
            .any(|c| (c.0 - c.2).abs() >= 0.25 || (c.1 - c.3).abs() >= 0.25);
    }

    /// PC 拖文件进窗口时，当前处于展开的文件夹页则返回该文件夹名，
    /// 拖入的 EPUB 直接导入到这个文件夹内并排最前。
    pub(crate) fn dropped_folder_at(&self) -> Option<String> {
        if let crate::app::View::Folder(name) = &self.view {
            Some(name.clone())
        } else {
            None
        }
    }

    pub fn draw_shelf(&mut self, ui: &mut Ui, st: &Style) {
        if self.shelf_tab == 1 {
            self.draw_my(ui, st);
            return;
        }
        // 主书架自己重画时，文件夹页的书架底图快照已过期
        self.folder_bg = None;
        let w = ui.w;
        let h = ui.h;
        ui.fill(SHELF_BG);
        let body = Rect::new(0.0, TOP_H, w, (h - TOP_H - NAV_H).max(1.0));
        let g = shelf_grid(w, self.settings.shelf_cols as usize);
        // 顶层条目：文件夹在前，未收纳的书按书库顺序在后
        let items = self.shelf_items();
        let n = items.len();
        let rows = (n + g.cols - 1) / g.cols;
        let content_h = rows as f32 * g.cell_h + GRID_PAD * 2.0 + GRID_GAP;
        let max_scroll = (content_h - body.h).max(0.0);
        // 书变少（删除 / 切换排序）后滚动位置立刻夹回范围内，避免初始位置停在半空。
        if !self.shelf_over_anim {
            self.shelf_scroll = self.shelf_scroll.clamp(0.0, max_scroll);
            self.shelf_scroll_target = self.shelf_scroll_target.clamp(0.0, max_scroll);
        }
        let now = self.time;
        let dt = if ui.input.dt > 0.0 { ui.input.dt } else { 0.016 };
        // 每次新按下清掉「长按已消费」标记，保证之后的普通点击照常生效
        if ui.input.press_started {
            self.shelf_lp_done = false;
        }

        if n == 0 {
            // 空书架：居中插画 + 文案（蓝色「去书城」按钮在线版才有，这里不画）
            let cy = body.y + body.h * 0.40;
            for k in 0..3 {
                let bw = 46.0 - k as f32 * 10.0;
                let br = Rect::new(w * 0.5 - bw * 0.5 + k as f32 * 6.0 - 6.0, cy - 40.0 + k as f32 * 8.0, bw, 56.0 - k as f32 * 8.0);
                ui.fill_rect(br, Color::rgb(0xDD, 0xDE, 0xE2));
            }
            ui.text_center("书架空空如也，感觉人生已经到达了巅峰。", w * 0.5, cy + 44.0, 14.0, Color::rgb(0x99, 0x99, 0x99), false);
        } else {
            ui.push_clip(body);
            // 滚动 + 过伸回弹：拖到顶/底继续拉时按橡皮筋阻尼位移，松手 0.28s ease-out 弹回。
            // 书架网格里卡片自己注册了 hit（后注册在上层），从卡片上起手时 active 不是滚动区，
            // 所以拖动位移直接取指针的 move_delta，保证整片书架区域都能拖。
            const OVER_CAP: f32 = 110.0;
            let sresp = ui.hit(wid("shelf_scroll", 0), body);
            let inh = &*ui.input;
            let press_in_body = inh.press_pos.y >= body.y && inh.press_pos.y <= body.bottom() && inh.press_pos.x >= 0.0 && inh.press_pos.x <= ui.w;
            let dragging = self.shelf_drag.is_none() && inh.down && inh.active_moved && (sresp.dragging || (press_in_body && !self.shelf_edit));
            if dragging {
                if self.shelf_press.is_some() {
                    self.shelf_press = None;
                }
                let dy = if sresp.dragging { sresp.drag_dy } else { inh.move_delta.1 };
                if self.shelf_over_anim {
                    // 回弹动画中途又被按住：把当前显示位移换算回原始过伸量，接着拖不跳
                    let d = self.shelf_over.abs().min(OVER_CAP - 0.5);
                    self.shelf_over_from = OVER_CAP * d / (OVER_CAP - d);
                    self.shelf_over_anim = false;
                }
                let nd = self.shelf_scroll - dy;
                // 已经过伸时：手指停住（dy≈0）保持过伸；往回拉先抵消过伸量，抵消完剩下的位移才变成真正滚动。
                let back_pull = (self.shelf_over > 0.01 && dy < 0.0) || (self.shelf_over < -0.01 && dy > 0.0);
                if self.shelf_over.abs() > 0.01 && !back_pull && nd >= 0.0 && nd <= max_scroll {
                    // 手指没动或仍朝过伸方向：保持当前过伸，不归零
                } else if self.shelf_over > 0.01 && back_pull {
                    let used = dy.abs().min(self.shelf_over_from);
                    self.shelf_over_from -= used;
                    self.shelf_over = if self.shelf_over_from > 0.05 { rubber(self.shelf_over_from, OVER_CAP) } else { 0.0 };
                    self.shelf_scroll = if self.shelf_over > 0.05 { 0.0 } else { self.shelf_over_from = 0.0; (-dy - used).max(0.0) };
                } else if self.shelf_over < -0.01 && back_pull {
                    let used = dy.abs().min(self.shelf_over_from);
                    self.shelf_over_from -= used;
                    self.shelf_over = if self.shelf_over_from > 0.05 { -rubber(self.shelf_over_from, OVER_CAP) } else { 0.0 };
                    self.shelf_scroll = if self.shelf_over < -0.05 { max_scroll } else { self.shelf_over_from = 0.0; (max_scroll - (dy - used)).max(0.0) };
                } else if nd < 0.0 {
                    self.shelf_over_from = (self.shelf_over_from - nd).min(420.0);
                    self.shelf_over = rubber(self.shelf_over_from, OVER_CAP);
                    self.shelf_scroll = 0.0;
                    self.shelf_scroll_target = 0.0;
                } else if nd > max_scroll {
                    self.shelf_over_from = (self.shelf_over_from + nd - max_scroll).min(420.0);
                    self.shelf_over = -rubber(self.shelf_over_from, OVER_CAP);
                    self.shelf_scroll = max_scroll;
                } else {
                    self.shelf_over_from = 0.0;
                    self.shelf_over = 0.0;
                    self.shelf_scroll = nd;
                }
            } else {
                // 滚轮不再一帧硬跳：目标位置逐帧指数逼近，绘制时自然连续滚动（约 20/s 收敛）
                self.shelf_scroll_target = self.shelf_scroll_target.clamp(0.0, max_scroll);
                if sresp.hover && inh.scroll.abs() > 0.01 {
                    self.shelf_scroll_target = (self.shelf_scroll_target - inh.scroll).clamp(0.0, max_scroll);
                    self.next_anim = self.next_anim.min(std::time::Instant::now());
                }
                let diff = self.shelf_scroll_target - self.shelf_scroll;
                if diff.abs() > 0.05 {
                    let k = 1.0 - (-dt * 20.0).exp();
                    self.shelf_scroll += diff * k;
                    if (self.shelf_scroll_target - self.shelf_scroll).abs() < 0.25 {
                        self.shelf_scroll = self.shelf_scroll_target;
                    }
                } else {
                    self.shelf_scroll = self.shelf_scroll_target;
                }
                if !self.shelf_over_anim && self.shelf_over.abs() > 0.01 && !inh.down {
                    self.shelf_over_anim = true;
                    self.shelf_over_t0 = now;
                    self.shelf_over_from = self.shelf_over;
                }
            }
            if dragging {
                // 手指滚动/过伸期间目标与当前同步，松手后滚轮才从当前落点继续平滑滚
                self.shelf_scroll_target = self.shelf_scroll;
            }
            // 过伸方向：顶部下拉（shelf_over > 0）内容整体下移，底部上拉（< 0）内容整体上移。
            let mut sy = body.y + GRID_PAD - self.shelf_scroll + self.shelf_over;
            // 拖拽中的浮层：跟手（原尺寸、无缩放动画）、贴边自动滚动、计算落点意图
            let mut drag_intent = DropIntent::None;
            if let Some(mut d) = self.shelf_drag.take() {
                let ptr = inh.ptr;
                // 长按拿起浮起动画（0→1，约 0.16s），给用户明确的「已进入拖拽态」视觉反馈。
                d.lift = (d.lift + dt / 0.16).min(1.0);
                let nx = ptr.x - d.off_x;
                let ny = ptr.y - d.off_y;
                // 手指在真实屏幕上会有轻微抖动：相对拿起瞬间的累计位移超过 16dp 才算开始拖动；
                // 且必须等浮起动画过半（拿起可见），避免刚长按到就微动触发合并/换位。
                if (nx - d.start_x).abs() + (ny - d.start_y).abs() > 16.0 && d.lift >= 0.5 {
                    d.moved = true;
                }
                d.x = nx;
                d.y = ny;
                if ptr.y < body.y + 48.0 {
                    self.shelf_scroll = (self.shelf_scroll - 340.0 * dt).clamp(0.0, max_scroll);
                } else if ptr.y > body.bottom() - 48.0 {
                    self.shelf_scroll = (self.shelf_scroll + 340.0 * dt).clamp(0.0, max_scroll);
                }
                self.shelf_scroll_target = self.shelf_scroll;
                sy = body.y + GRID_PAD - self.shelf_scroll + self.shelf_over;
                if d.moved {
                    let (base_intent, pot_intent) = self.shelf_drop_intent(&items, &g, sy, ptr.x, ptr.y, &d);
                    // 落点默认就是「移入文件夹 / 合并为文件夹」；在目标上方停住满 1 秒才切换成
                    // 「调整顺序」（此时才出现挤出槽位动画/换位提示）。移出目标范围立即清零重算。
                    let pk = pot_intent.as_ref().map(|p| (p.target_idx().unwrap_or(0), matches!(p, DropIntent::IntoFolder { .. })));
                    if pk.is_some() && pk == self.shelf_drag_dwell_key {
                        self.shelf_drag_dwell += dt;
                    } else {
                        self.shelf_drag_dwell_key = pk;
                        self.shelf_drag_dwell = if pk.is_some() { dt } else { 0.0 };
                    }
                    let ready = pk.is_some() && self.shelf_drag_dwell >= 1.0;
                    drag_intent = if ready { base_intent } else { pot_intent.unwrap_or(base_intent) };
                } else {
                    self.shelf_drag_dwell = 0.0;
                    self.shelf_drag_dwell_key = None;
                }
                if inh.down && !inh.released {
                    self.shelf_drag = Some(d);
                } else {
                    let on_source = Rect::new(d.x, d.y, d.w, d.h).contains(crate::ui::pos(ptr.x, ptr.y));
                    if !d.moved || (matches!(drag_intent, DropIntent::None) && on_source) {
                        // 原地长按松手（或只是轻微抖动后仍落在原格）：进入编辑态并选中这一项。
                        // 文件夹不可被选中：只在主书架编辑态下保留现有书选择，不选中文件夹。
                        self.shelf_edit = true;
                        self.shelf_edit_at = now;
                        if d.folder.is_none() {
                            self.shelf_sel.clear();
                            if !d.path.as_os_str().is_empty() {
                                self.shelf_sel.insert(d.path.clone());
                            }
                        }
                        self.shelf_lp_done = true;
                        self.redraw();
                    } else {
                        let changed = self.shelf_drop(&d, drag_intent.clone());
                        // 落位可能改了顶层顺序 / 文件夹结构，立刻作废编辑态底图快照，
                        // 避免松手当帧命中旧顺序底图导致「视觉没跟上实际状态」。
                        self.shelf_edit_bg = None;
                        self.shelf_lp_done = true;
                        self.redraw();
                        if changed {
                            // 本帧的 items / n / sy 是落位前算的；直接重画一整页不带着旧顺序，
                            // 否则当帧把旧画面拍进新 edit_key 快照，之后会一直看到旧顺序。
                            ui.pop_clip();
                            self.draw_shelf(ui, st);
                            return;
                        }
                    }
                }
            }
            if self.shelf_drag.is_none() {
                self.shelf_drag_dwell = 0.0;
                self.shelf_drag_dwell_key = None;
            }
            let hover_idx = drag_intent.target_idx();
            let mut clicked: Option<ShelfItem> = None;
            let mut pressed: Option<ShelfPress> = None;
            let dragging_active = self.shelf_drag.is_some();
            // 拖拽挤出位置动画：悬停在可换位目标上时，中间条目滑向相邻槽位让出位置
            if dragging_active {
                let to_idx = match &drag_intent {
                    DropIntent::ReorderBook { hi, .. } | DropIntent::ReorderBookToFolder { hi } | DropIntent::ReorderFolder { hi, .. } => Some(*hi),
                    _ => None,
                };
                let src_idx = self.shelf_drag.as_ref().and_then(|d| {
                    items.iter().position(|it| match (&d.folder, it) {
                        (Some(fname), ShelfItem::Folder(fi)) => self.lib.folders.get(*fi).is_some_and(|f| &f.name == fname),
                        (None, ShelfItem::Book(ei)) => self.lib.entries.get(*ei).is_some_and(|e| e.path == d.path),
                        _ => false,
                    })
                });
                self.update_drag_slots(n, src_idx, to_idx, g.cols, g.cell_w, g.cell_h, dt);
            } else if !self.drag_slots.is_empty() {
                self.drag_slots.clear();
            }
            // 编辑态底图快照：封面/文字/进度条等不变，仅选中徽标随 shelf_sel 变化。
            // 命中时贴回整块 body 底图（一次 1:1 memcpy），跳过逐格封面重绘，只重画徽标。
            let (sw, sh) = (ui.surface.width(), ui.surface.height());
            // 快照失效键必须反映整块 body 的真实内容：
            // * 顶层顺序/增删/文件夹解散合并改名 → lib.top 签名；
            // * 封面后台解码到货 → covers.done_seq()；
            // * 主题、尺寸、滚动、列数、条目数。
            // 故意不含 hover_idx 与 shelf_sel：悬停移动、勾选/取消只重画徽标，不重建底图。
            let mut shelf_sig: u64 = 0xcbf29ce4_8422_2325;
            for tok in &self.lib.top {
                for b in tok.bytes() {
                    shelf_sig = (shelf_sig ^ b as u64).wrapping_mul(0x100_0000_01b3);
                }
                shelf_sig = (shelf_sig ^ 0xff).wrapping_mul(0x100_0000_01b3);
            }
            shelf_sig ^= self.covers.done_seq().wrapping_mul(0x9e37_79b9_7f4a_7c15);
            shelf_sig ^= (self.settings.night_mode as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let edit_key = (shelf_sig, sw, sh, self.shelf_scroll.round() as i32, g.cols, n, -1i64);
            // 主题/背景变化时清掉底图，避免沿用旧配色
            if self.shelf_edit_bg.as_ref().is_some_and(|k| k.1 != sw || k.2 != sh) {
                self.shelf_edit_bg = None;
            }
            let hit_edit_bg = self.shelf_edit
                && !dragging_active
                && self.folder_snap_req.is_none()
                && self.shelf_over.abs() < 0.5
                && self.shelf_edit_bg.as_ref().is_some_and(|k| {
                    (k.0, k.1, k.2, k.3, k.4, k.5, k.6) == edit_key
                });
            if hit_edit_bg {
                if let Some((_, _, _, _, _, _, _, pic, _)) = &self.shelf_edit_bg {
                    ui.draw_pic(pic, body, 0.0, 1.0);
                }
            }
            let mut badges: Vec<(f32, f32, PathBuf)> = Vec::new();
            let mut folder_badges: Vec<(f32, f32, String)> = Vec::new();
            for row in 0..rows {
                for col in 0..g.cols {
                    let i = row * g.cols + col;
                    if i >= n {
                        break;
                    }
                    let x = GRID_PAD + col as f32 * (g.cell_w + GRID_GAP);
                    let y = sy + row as f32 * (g.cell_h + GRID_GAP);
                    let (dx_slot, dy_slot) = if dragging_active && self.drag_slots.len() == n && i < self.drag_slots.len() {
                        (self.drag_slots[i].0, self.drag_slots[i].1)
                    } else {
                        (col as f32 * (g.cell_w + GRID_GAP), row as f32 * (g.cell_h + GRID_GAP))
                    };
                    let dcell = Rect::new(GRID_PAD + dx_slot, sy + dy_slot, g.cell_w, g.cell_h);
                    if dcell.y + g.cell_h < body.y - 4.0 || dcell.y > body.bottom() + 4.0 {
                        continue;
                    }
                    let cell = Rect::new(x, y, g.cell_w, g.cell_h);
                    let id = wid("shelf_cell", i as i64);
                    let resp = ui.hit(id, cell);
                    // 退回主书架后的抖动延迟内不响应格子点击/长按，避免关闭浮层的连点误选书籍
                    let guarded = now < self.shelf_tap_guard;
                    // 编辑态 / 拖拽落位那一次抬指不算点击（否则松手立刻把刚选中的书取消、退出编辑）
                    let click_ok = resp.clicked && !self.shelf_lp_done && !dragging_active && !guarded;
                    if resp.clicked {
                        self.shelf_lp_done = false;
                    }
                    let hi = hover_idx == Some(i);
                    let merge_hi = hi && matches!(drag_intent, DropIntent::Merge { .. } | DropIntent::IntoFolder { .. });
                    // 编辑态复用底图时不把悬停描边画进底图（否则快照带上某一格高亮会残留），
                    // 悬停反馈改由命中后的叠加层绘制。
                    let cell_hi = if self.shelf_edit && !dragging_active { false } else { hi };
                    match items[i] {
                        ShelfItem::Book(ei) => {
                            let e = self.lib.entries[ei].clone();
                            let is_src = self
                                .shelf_drag
                                .as_ref()
                                .is_some_and(|d| d.folder.is_none() && d.path == e.path);
                            if !is_src && !hit_edit_bg {
                                self.draw_shelf_cell(ui, &e, dcell, &g, cell_hi, merge_hi, Some(&mut badges));
                            }
                            if click_ok {
                                clicked = Some(items[i]);
                            }
                            if !guarded && ui.input.press_started && resp.hover && self.shelf_drag.is_none() {
                                pressed = Some(ShelfPress {
                                    path: e.path.clone(),
                                    folder: None,
                                    t0: now,
                                    pos: ui.input.ptr,
                                    cell,
                                });
                            }
                        }
                        ShelfItem::Folder(fi) => {
                            let f = self.lib.folders[fi].clone();
                            let is_src = self
                                .shelf_drag
                                .as_ref()
                                .is_some_and(|d| d.folder.as_deref() == Some(f.name.as_str()));
                            if !is_src && !hit_edit_bg {
                                self.draw_folder_cell(ui, &f.name, dcell, &g, hi, false);
                            }
                            if self.shelf_edit {
                                // 记录文件夹格位置：底图快照命中时无法从快照里重搜文件夹内选中数，
                                // 需由叠加层按当前 shelf_sel 重画「已选 N 本」徽标。
                                folder_badges.push((
                                    dcell.x + COVER_SIDE + g.cover_w - 14.0,
                                    dcell.y + COVER_TOP + 14.0,
                                    f.name.clone(),
                                ));
                            }
                            if click_ok {
                                clicked = Some(items[i]);
                            }
                            if !guarded && ui.input.press_started && resp.hover && self.shelf_drag.is_none() {
                                pressed = Some(ShelfPress {
                                    path: PathBuf::new(),
                                    folder: Some(f.name.clone()),
                                    t0: now,
                                    pos: ui.input.ptr,
                                    cell,
                                });
                            }
                        }
                    }
                }
            }
            ui.pop_clip();
            // 编辑态底图快照：底图不含徽标，命中时只贴底图 + 按 shelf_sel 重画徽标，
            // 快速重复选中/取消时跳过整排封面 / 文字 / 进度条重绘。
            if self.shelf_edit && !dragging_active && self.folder_snap_req.is_none() && self.shelf_over.abs() < 0.5 {
                if hit_edit_bg {
                    if let Some((_, _, _, _, _, _, _, _, snap_badges)) = &self.shelf_edit_bg {
                        let snap_badges = snap_badges.clone();
                        for (cx, cy, p) in &snap_badges {
                            Self::draw_sel_badge(ui, *cx, *cy, self.shelf_sel.contains(p));
                        }
                    }
                    for (cx, cy, name) in &folder_badges {
                        let picked = self
                            .lib
                            .folder_entries_sorted(name)
                            .iter()
                            .filter(|e| self.shelf_sel.contains(&e.path))
                            .count();
                        if picked > 0 {
                            ui.fill_circle(*cx, *cy, 11.0, ACCENT);
                            ui.text_center(&picked.to_string(), *cx, *cy, 12.0, Color::white(), true);
                        }
                    }
                } else {
                    // 截取 body 区物理像素作为「无徽标」底图（此刻徽标尚未绘制）。
                    let s = ui.surface.height() as f32 / h.max(1.0);
                    let y0 = ((body.y * s).round() as usize).min(sh as usize);
                    let y1 = ((body.bottom() * s).round() as usize).min(sh as usize);
                    let stride = sw as usize * 4;
                    let px = ui.surface.pixels();
                    let mut data = Vec::with_capacity(y1.saturating_sub(y0) * stride);
                    for y in y0..y1 {
                        let o = y * stride;
                        if o + stride <= px.len() {
                            data.extend_from_slice(&px[o..o + stride]);
                        }
                    }
                    let pic_h = (data.len() / stride.max(1)) as u32;
                    if pic_h > 0 {
                        let pic = Arc::new(crate::ui::Pic { w: sw, h: pic_h, data });
                        self.shelf_edit_bg = Some((
                            edit_key.0, edit_key.1, edit_key.2, edit_key.3, edit_key.4,
                            edit_key.5, edit_key.6, pic, badges.clone(),
                        ));
                    }
                    for (cx, cy, p) in &badges {
                        Self::draw_sel_badge(ui, *cx, *cy, self.shelf_sel.contains(p));
                    }
                }
            } else {
                if !self.shelf_edit {
                    self.shelf_edit_bg = None;
                }
                for (cx, cy, p) in &badges {
                    Self::draw_sel_badge(ui, *cx, *cy, self.shelf_sel.contains(p));
                }
            }
            // 拖拽浮层（原尺寸跟手、不缩放）：先阴影再按书格 / 文件夹样式绘制
            if let Some(d) = self.shelf_drag.clone() {
                let cell = Rect::new(d.x, d.y, d.w, d.h);
                ui.fill_round_rect(Rect::new(cell.x + 2.0, cell.y + 4.0, cell.w, cell.h), 2.0, Color::rgba(0, 0, 0, 36));
                if let Some(fname) = &d.folder {
                    self.draw_folder_cell(ui, fname, cell, &g, false, false);
                } else if let Some(e) = self.lib.entry_of(&d.path).cloned() {
                    self.draw_shelf_cell(ui, &e, cell, &g, false, false, None);
                }
                // 落点提示：合并 / 放入文件夹 / 调整顺序
                let hint = match &drag_intent {
                    DropIntent::None => String::new(),
                    DropIntent::IntoFolder { .. } => "松手移入文件夹 · 停住1秒调整顺序".to_string(),
                    DropIntent::Merge { .. } => "松手合并为文件夹 · 停住1秒调整顺序".to_string(),
                    DropIntent::ReorderBook { .. } | DropIntent::ReorderBookToFolder { .. } | DropIntent::ReorderFolder { .. } => {
                        "松手调整顺序".to_string()
                    }
                };
                if !hint.is_empty() && d.moved {
                    let hw = ui.text_w(&hint, 13.0, false) + 28.0;
                    let hr = Rect::new((w - hw) * 0.5, body.bottom() - 48.0, hw, 32.0);
                    ui.fill_round_rect(hr, 16.0, Color::rgba(34, 34, 38, 215));
                    ui.text_center(&hint, hr.cx(), hr.cy(), 13.0, Color::white(), false);
                }
            }
            if let Some(pr) = pressed {
                self.shelf_press = Some(pr);
            }
            if let Some(what) = clicked {
                self.shelf_press = None;
                match what {
                    ShelfItem::Book(ei) => {
                        if let Some(p) = self.lib.entries.get(ei).map(|e| e.path.clone()) {
                            if self.shelf_edit {
                                if now - self.shelf_edit_at > 0.25 {
                                                                        if self.shelf_sel.contains(&p) {
                                        self.shelf_sel.remove(&p);
                                        // 选择/操作栏状态只由顶栏 ✓ 解除：取消到 0 本也保持操作栏，
                                        // 避免连点取消选中时误退出、再想操作得重新长按。
                                    } else {
                                        self.shelf_sel.insert(p);
                                    }
                                }
                            } else {
                                self.open_path(&p);
                            }
                        }
                    }
                    ShelfItem::Folder(fi) => {
                        if let Some(f) = self.lib.folders.get(fi).cloned() {
                            // 点击文件夹永远直接打开、让用户选具体书籍；不把文件夹本身做成可选中项。
                            // （长按 300ms 仍会弹出编辑操作栏并选中文件夹，用于删除/解散/改名等操作。）
                            // 编辑态在主书架与文件夹页之间共享：主书架有操作菜单时进文件夹也保持菜单，
                            // 返回主书架继续选择，不必重新长按激活。
                            let was_edit = self.shelf_edit;
                            self.view = View::Folder(f.name.clone());
                            // 当前这一帧的主书架已经画完（顶栏/底栏在函数尾部，截屏放在 draw_shelf 结尾），
                            // 下一帧文件夹页直接复用这张顶栏快照，不再为了底图把整个书架重画一遍。
                            self.folder_snap_req = Some(f.name.clone());
                            self.folder_scroll = 0.0;
                            self.folder_over = 0.0;
                            self.folder_over_anim = false;
                            self.folder_edit = was_edit;
                            self.folder_edit_at = now;
                            self.folder_frame = None;
                            self.folder_rename = None;
                            self.folder_rename_focus = false;
                                                        self.drag_slots.clear();
                            self.redraw();
                        }
                    }
                }
            }
        }

        // 顶栏下沿渐隐阴影（`bookshelf_header_shadow`）
        ui.vgrad(Rect::new(0.0, TOP_H, w, 8.0), Color::rgba(0, 0, 0, 34), Color::rgba(0, 0, 0, 0));
        // 顶栏：纯 #65A7FF，内边距 4dp，图标白色 24dp（无标题文字）
        ui.fill_rect(Rect::new(0.0, 0.0, w, TOP_H), SHELF_BLUE);
        if self.shelf_edit {
            // 编辑态：左侧 ✓，右侧 详情 / 移动到 / 删除
            let done = Rect::new(4.0, 4.0, 48.0, 48.0);
            if ui.icon_button(wid("shelf_done", 0), done, Icon::Check, Color::white(), 24.0) {
                self.shelf_edit = false;
                self.shelf_sel.clear();
                self.redraw();
            }
            let mut right = w - 4.0;
            for (i, ic) in [Icon::Trash, Icon::Folder, Icon::Info].iter().enumerate() {
                let br = Rect::new(right - 48.0, 4.0, 48.0, 48.0);
                if ui.icon_button(wid("shelf_edit_act", i as i64), br, *ic, Color::white(), 24.0) {
                    match i {
                        0 => self.begin_delete(),
                        1 => {
                            if self.shelf_sel.is_empty() {
                                self.toast("请先选择要移动的书");
                            } else {
                                self.move_back_folder = None;
                                self.view = View::MoveTo;
                                self.view_scroll = 0.0;
                                self.redraw();
                            }
                        }
                        _ => {
                            if !self.shelf_sel.is_empty() {
                                // 按书库顺序收集选中书籍：单本直接弹一页，多本可在浮窗里左右滑切换。
                                let list: Vec<PathBuf> = self
                                    .lib
                                    .entries
                                    .iter()
                                    .filter(|e| self.shelf_sel.contains(&e.path))
                                    .map(|e| e.path.clone())
                                    .collect();
                                if !list.is_empty() {
                                    self.open_detail(list);
                                }
                            } else {
                                self.toast("请先选择要查看详情的书");
                            }
                        }
                    }
                }
                right -= 48.0;
            }
        } else {
            let r_imp = Rect::new(w - 4.0 - 48.0, 4.0, 48.0, 48.0);
            let r_sort = Rect::new(w - 4.0 - 96.0, 4.0, 48.0, 48.0);
            if ui.icon_button(wid("shelf_import", 0), r_imp, Icon::Plus, Color::white(), 26.0) {
                self.open_import();
            }
            if ui.icon_button(wid("shelf_sort", 0), r_sort, Icon::Sort, Color::white(), 22.0) {
                self.sort_scroll = 0.0;
                self.view = View::Sort;
                self.redraw();
            }
        }

        // 底部导航 / 编辑操作条：白底 56dp、顶部 1px 分隔线
        let nav = Rect::new(0.0, h - NAV_H, w, NAV_H);
        ui.fill_rect(nav, Color::white());
        ui.fill_rect(Rect::new(0.0, nav.y, w, 1.0), Color::rgb(0xDD, 0xDD, 0xDD));
        if self.shelf_edit {
            let n_sel = self.shelf_sel.len();
            let all = n_sel == self.lib.entries.len() && !self.lib.entries.is_empty();
            let sel_r = Rect::new(8.0, nav.y, 96.0, NAV_H);
            let col = Color::rgb(0x65, 0xA7, 0xFF);
            if ui.text_button(wid("shelf_selall", 0), sel_r, if all { "取消全选" } else { "全选" }, col, Color::rgba(0, 0, 0, 12), 16.0, false) {
                if all {
                    self.shelf_sel.clear();
                } else {
                    self.shelf_sel = self.lib.entries.iter().map(|e| e.path.clone()).collect();
                }
            }
            let center_txt = format!("已选 {n_sel} 本");
            ui.text_center(&center_txt, w * 0.5, nav.cy(), 15.0, Color::rgb(0x33, 0x33, 0x33), false);
            let del_r = Rect::new(w - 8.0 - 96.0, nav.y, 96.0, NAV_H);
            let can_del = n_sel > 0;
            if ui.text_button(wid("edit_del", 0), del_r, "删除", if can_del { Color::rgb(0xE8, 0x55, 0x4D) } else { NAV_OFF }, Color::rgba(0, 0, 0, 12), 16.0, false) && can_del {
                self.begin_delete();
            }
        } else {
            let half = w * 0.5;
            let items = [(Icon::Home, "书架"), (Icon::User, "设置")];
            for (i, (ic, label)) in items.iter().enumerate() {
                let cr = Rect::new(i as f32 * half, nav.y, half, NAV_H);
                let resp = ui.hit(wid("shelf_nav", i as i64), cr);
                let col = if i == self.shelf_tab as usize { ACCENT } else { NAV_OFF };
                ui.icon(*ic, cr.cx(), nav.y + 18.0, 30.0, col, 1.8);
                ui.text_center(label, cr.cx(), nav.y + 44.0, 10.0, col, i == self.shelf_tab as usize);
                if resp.clicked && i == 1 {
                    self.shelf_tab = 1;
                    self.my_scroll = 0.0;
                    // 切到「我的」：停止还没开始的封面预解码，避免页面切换后后台继续吃 CPU。
                    self.covers.cancel_pending();
                    self.resize_t0 = None;
                    // 点击发生在绘制书架期间：立即请求下一帧画「我的」，不等鼠标移动才切换。
                    self.redraw();
                }
            }
        }
        if let Some(name) = self.folder_snap_req.take() {
            let sw = ui.surface.width();
            let sh = ui.surface.height();
            // 只截文件夹页真正露出来的顶部 20%（物理像素条），避免全屏 7MB 级拷贝。
            let top_px = ((h - (h * 0.80).round().clamp(200.0, h)) / h.max(1.0) * sh as f32).ceil() as u32;
            let top_px = top_px.clamp(1, sh);
            let bytes = sw as usize * top_px as usize * 4;
            let data = ui.surface.pixels()[..bytes.min(ui.surface.pixels().len())].to_vec();
            self.folder_bg = Some((name, sw, sh, Arc::new(crate::ui::Pic { w: sw, h: top_px, data })));
        }
        let _ = st;
    }

    /// 一格书：封面（等比 contain 完整显示、不裁剪，沿实际封面画一条浅色细边）+ 编辑徽标。
    /// `hi`：拖拽悬停目标高亮；`merge_hi`：悬停在书封中央（松手会合并成文件夹），描边更实。
    /// 不再有任何按下 / 长按缩放动画（封面恒为 1.0）。
    fn draw_shelf_cell(
        &mut self,
        ui: &mut Ui,
        e: &Entry,
        cell: Rect,
        g: &ShelfGrid,
        hi: bool,
        merge_hi: bool,
        badge_out: Option<&mut Vec<(f32, f32, PathBuf)>>,
    ) {
        let cov = Rect::new(cell.x + COVER_SIDE, cell.y + COVER_TOP, g.cover_w, g.cover_h);
        // 文件夹页只认整尺寸精确缓存：不先拿文件夹格小缩略图放大顶替，避免换图时看起来尺寸/清晰度跳一下。
        let in_folder_page = matches!(self.view, View::Folder(_));
        let pic = if in_folder_page {
            self.cover_pic_exact(e, cov.w, cov.h)
        } else {
            self.cover_pic(e, cov.w, cov.h)
        };
        let confirmed_missing = pic.is_none() && self.cover_confirmed_missing(e, cov.w, cov.h);
        // 封面背后不再画阴影 / 底块：封面最终显示区域（contain，居中）。
        let shown = match &pic {
            Some(p) => {
                let s = (cov.w / p.w as f32).min(cov.h / p.h as f32);
                let dw = (p.w as f32 * s).max(1.0);
                let dh = (p.h as f32 * s).max(1.0);
                let dr = Rect::new(cov.cx() - dw * 0.5, cov.cy() - dh * 0.5, dw, dh);
                ui.draw_pic(p, dr, 0.0, 1.0);
                dr
            }
            None => {
                // 文件夹页等整尺寸解码时只画书名、不铺灰底（整尺寸到达后直接按最终尺寸出现）；
                // 主书架与确认无封面的书保持原来的灰底占位。
                if !in_folder_page || confirmed_missing {
                    ui.fill_rect(cov, COVER_PH);
                }
                let lines = title_two_lines(ui, &book_title(e), cov.w - 12.0, 14.0);
                let lh = 19.0;
                let mut y = cov.cy() - lines.len() as f32 * lh * 0.5 + lh * 0.72;
                for l in &lines {
                    ui.text_center(l, cov.cx(), y, 14.0, Color::rgb(0x66, 0x66, 0x66), false);
                    y += lh;
                }
                cov
            }
        };
        // 浅色不显眼的 1dp 细边，包裹实际封面矩形（随封面实际尺寸自适应，不是固定盒子）
        if !in_folder_page || pic.is_some() || confirmed_missing {
            draw_cover_border(ui, shown);
        }
        if hi {
            let hl = if merge_hi { Color::rgba(0x65, 0xA7, 0xFF, 235) } else { Color::rgba(0x65, 0xA7, 0xFF, 150) };
            ui.stroke_round_rect(shown.inset(-2.0), 3.0, if merge_hi { 2.5 } else { 1.6 }, hl);
        }
        // 底部进度条：贴在封面实际显示区域的底部（左右各缩进 4dp、高 3dp）
        if pic.is_some() {
            let bar = Rect::new(shown.x + 4.0, shown.bottom() - 7.0, (shown.w - 8.0).max(2.0), 3.0);
            ui.fill_round_rect(bar, 1.5, Color::rgba(255, 255, 255, 102));
            if let Some(pct) = self.progress.percent(&entry_key(e)) {
                let pct = pct.clamp(0.0, 1.0);
                if pct > 0.01 {
                    let fw = (bar.w * pct).max(3.0);
                    ui.fill_round_rect(Rect::new(bar.x, bar.y, fw, bar.h), 1.5, ACCENT);
                }
            }
        }
        // 编辑态右上 20dp 圆形选择徽标（贴实际封面右上角；主书架编辑态与文件夹页编辑态共用）
        // 传了 badge_out 时只登记圆心、由调用方统一绘制（底图快照复用时不重画整排封面）。
        if self.shelf_edit || self.folder_edit {
            let (cx, cy) = (shown.right() - 4.0 - 10.0, shown.y + 4.0 + 10.0);
            if let Some(out) = badge_out {
                out.push((cx, cy, e.path.clone()));
            } else {
                Self::draw_sel_badge(ui, cx, cy, self.shelf_sel.contains(&e.path));
            }
        }
    }

    fn draw_sel_badge(ui: &mut Ui, cx: f32, cy: f32, on: bool) {
        if on {
            ui.fill_circle(cx, cy, 10.0, ACCENT);
            ui.icon(Icon::Check, cx, cy, 13.0, Color::white(), 2.2);
        } else {
            ui.fill_circle(cx, cy, 10.0, Color::rgba(0, 0, 0, 90));
            ui.stroke_circle(cx, cy, 6.5, 1.5, Color::white());
        }
    }

    /// 文件夹格（参考阅读器`BookImageFolderView` 样式）：
    /// 封面区域里把文件夹内的书封按 **两列** 排成 2×2 小格（最多显示 4 本，封面等比完整显示不裁剪，
    /// 不足 4 本的空位是白卡片），底部一条 `#98B5E2` 蓝色标签条（随格子等比增高、直角、居中白字）。
    fn draw_folder_cell(&mut self, ui: &mut Ui, name: &str, cell: Rect, g: &ShelfGrid, hi: bool, sel: bool) {
        let x = cell.x + COVER_SIDE;
        let y = cell.y + COVER_TOP;
        let w = g.cover_w;
        let h = g.cover_h;
        let bar_h = (g.cell_w * 0.156).clamp(12.0, 30.0);
        let label_px = (bar_h * 0.62).clamp(10.0, 16.0);
        let area_h = (h - bar_h - 2.0).max(8.0);
        let (cnt, entries) = self.lib.folder_preview_sorted(name, 4);
        // 后台预缩文件夹格内将要用到的小封面，避免翻回书架时集中同步解码。
        if cnt <= 1 {
            if let Some(e) = entries.first() {
                self.schedule_cover(e, (w - 2.0).max(2.0), (area_h - 2.0).max(2.0));
            }
        } else {
            let gap = 3.0f32;
            let mw = ((w - gap) * 0.5).floor();
            let mh = ((area_h - gap) * 0.5).floor();
            for e in entries.iter().take(4) {
                self.schedule_cover(e, (mw - 2.0).max(2.0), (mh - 2.0).max(2.0));
            }
        }
        if cnt <= 1 {
            // 只有 1 本（或空的瞬间）：整块一张封面 / 占位
            let r = Rect::new(x, y, w, area_h);
            let mut drew = false;
            if let Some(e) = entries.first() {
                let box_ = r.inset(1.0);
                if let Some(p) = self.cover_pic(e, box_.w, box_.h) {
                    let sc = (box_.w / p.w as f32).min(box_.h / p.h as f32);
                    let dw = (p.w as f32 * sc).max(1.0);
                    let dh = (p.h as f32 * sc).max(1.0);
                    ui.draw_pic(&p, Rect::new(box_.cx() - dw * 0.5, box_.cy() - dh * 0.5, dw, dh), 0.0, 1.0);
                    drew = true;
                }
                if !drew {
                    let box_ = r.inset(2.0);
                    ui.fill_rect(box_, COVER_PH);
                    let lines = title_two_lines(ui, &book_title(e), box_.w - 12.0, 14.0);
                    let lh = 19.0;
                    let mut ty = box_.cy() - lines.len() as f32 * lh * 0.5 + lh * 0.72;
                    for l in &lines {
                        ui.text_center(l, box_.cx(), ty, 14.0, Color::rgb(0x66, 0x66, 0x66), false);
                        ty += lh;
                    }
                }
            }
        } else {
            // 两列排列：始终按 2×2 四块预期槽位算单格大小，只画实际存在的书（最多 4 本）；
        // 不足 4 本时保持槽位大小（例如 2 本占上排两格，不纵向拉满），不画空位边框。
            let gap = 3.0f32;
            let k = cnt.min(4);
            let mw = ((w - gap) * 0.5).floor();
            let mh = ((area_h - gap) * 0.5).floor();
            for slot in 0..k {
                let col = (slot % 2) as f32;
                let row = (slot / 2) as f32;
                let r = Rect::new(x + col * (mw + gap), y + row * (mh + gap), mw, mh);
                if let Some(e) = entries.get(slot) {
                    let box_ = r.inset(1.0);
                    if let Some(p) = self.cover_pic(e, box_.w, box_.h) {
                        let sc = (box_.w / p.w as f32).min(box_.h / p.h as f32);
                        let dw = (p.w as f32 * sc).max(1.0);
                        let dh = (p.h as f32 * sc).max(1.0);
                        ui.draw_pic(&p, Rect::new(box_.cx() - dw * 0.5, box_.cy() - dh * 0.5, dw, dh), 0.0, 1.0);
                    } else {
                        // 没有封面缩略图：浅灰占位 + 书名前两个字
                        let box_ = r.inset(2.0);
                        ui.fill_rect(box_, COVER_PH);
                        let t: String = book_title(e).chars().take(2).collect();
                        ui.text_center(&t, box_.cx(), box_.cy(), 13.0, Color::rgb(0x77, 0x77, 0x77), false);
                    }
                }
            }
        }
        // 底部蓝色标签条（参考阅读器：直角、浅蓝 #98B5E2、白字，随格子高度等比变化）
        let bar = Rect::new(x, y + h - bar_h, w, bar_h);
        ui.fill_rect(bar, Color::rgb(0x98, 0xB5, 0xE2));
        let label = ui.fit_text(name, bar.w - 6.0, label_px, false);
        ui.text_center(&label, bar.cx(), bar.cy(), label_px, Color::white(), false);
        // 与普通书籍封面同一套浅色细边框，文件夹格也包一圈，视觉上不再像悬浮贴片。
        draw_cover_border(ui, Rect::new(x, y, w, h));
        if hi {
            ui.stroke_round_rect(Rect::new(x, y, w, h).inset(-2.0), 3.0, 2.0, Color::rgba(0x65, 0xA7, 0xFF, 235));
        }
        // 编辑态右上：文件夹本身不可「点选」，显示被选中的书数量（0 本不显示）
        if self.shelf_edit {
            let picked = self
                .lib
                .folder_entries_sorted(name)
                .iter()
                .filter(|e| self.shelf_sel.contains(&e.path))
                .count();
            if picked > 0 {
                let (cx, cy) = (x + w - 14.0, y + 14.0);
                ui.fill_circle(cx, cy, 11.0, ACCENT);
                ui.text_center(&picked.to_string(), cx, cy, 12.0, Color::white(), true);
            }
        }
        let _ = sel;
    }

    /// 当前书架顶层条目：文件夹在前（按 folders 顺序），未收纳进文件夹的书在后（按 entries 顺序）。
    fn shelf_items(&self) -> Vec<ShelfItem> {
        self.lib
            .top_items()
            .into_iter()
            .map(|(is_folder, idx)| if is_folder { ShelfItem::Folder(idx) } else { ShelfItem::Book(idx) })
            .collect()
    }

    /// 指针 `(px, py)` 落在哪个格子：返回 `(停留 1 秒后的意图, 默认意图)`。
    /// 默认就是「移入文件夹 / 合并为文件夹」；在目标上方停满 1s 才切换为顶层换位 / 调整顺序。
    /// 文件夹拖到任何其它顶层条目都只换位。
    fn shelf_drop_intent(
        &self,
        items: &[ShelfItem],
        g: &ShelfGrid,
        sy: f32,
        px: f32,
        py: f32,
        d: &ShelfDrag,
    ) -> (DropIntent, Option<DropIntent>) {
        let mut hit: Option<usize> = None;
        for (i, it) in items.iter().enumerate() {
            let row = i / g.cols;
            let col = i % g.cols;
            let cell = Rect::new(
                GRID_PAD + col as f32 * (g.cell_w + GRID_GAP),
                sy + row as f32 * (g.cell_h + GRID_GAP),
                g.cell_w,
                g.cell_h,
            );
            if cell.contains(crate::ui::pos(px, py)) {
                hit = Some(i);
                break;
            }
            let _ = it;
        }
        let Some(hi) = hit else { return (DropIntent::None, None) };
        if let Some(fname) = &d.folder {
            // 拖的是文件夹：可以和任何其它顶层条目（文件夹或书）换位
            let same = matches!(items.get(hi), Some(ShelfItem::Folder(fi)) if self.lib.folders.get(*fi).is_some_and(|f| &f.name == fname));
            if !same {
                return (DropIntent::ReorderFolder { hi }, None);
            }
            return (DropIntent::None, None);
        }
        match items.get(hi).copied() {
            Some(ShelfItem::Folder(fi)) => {
                if self.lib.folders.get(fi).is_none() {
                    return (DropIntent::None, None);
                }
                // 书拖到文件夹格：默认移入文件夹；停满 1 秒才切换成与文件夹换位。
                (DropIntent::ReorderBookToFolder { hi }, Some(DropIntent::IntoFolder { hi, fi }))
            }
            Some(ShelfItem::Book(ti)) => {
                let Some(tp) = self.lib.entries.get(ti).map(|e| e.path.clone()) else { return (DropIntent::None, None) };
                if tp == d.path {
                    return (DropIntent::None, None);
                }
                if !self.lib.entries.iter().any(|e| e.path == d.path) {
                    return (DropIntent::None, None);
                }
                // 书拖到另一本书：默认合并为文件夹；停满 1 秒才切换成调整顺序。
                (DropIntent::ReorderBook { hi, ti }, Some(DropIntent::Merge { hi, target: tp }))
            }
            None => (DropIntent::None, None),
        }
    }

    /// 松手落位：执行换位 / 移入文件夹 / 合并成新文件夹。
    fn shelf_drop(&mut self, d: &ShelfDrag, intent: DropIntent) -> bool {
        if let Some(fname) = &d.folder {
            if let DropIntent::ReorderFolder { hi } = intent {
                let items = self.shelf_items();
                let target_tok = match items.get(hi) {
                    Some(ShelfItem::Folder(fi)) => self.lib.folders.get(*fi).map(|f| format!("F:{}", f.name)),
                    Some(ShelfItem::Book(ei)) => self.lib.entries.get(*ei).map(|e| format!("B:{}", e.path.to_string_lossy())),
                    None => None,
                };
                let drag_tok = format!("F:{fname}");
                if let Some(tt) = target_tok {
                    if let (Some(si), Some(ti)) = (
                        self.lib.top.iter().position(|t| *t == drag_tok),
                        self.lib.top.iter().position(|t| *t == tt),
                    ) {
                        if si != ti && self.lib.reorder_top(&drag_tok, &tt, si < ti) {
                            // 调整顺序后保留编辑态与选中项（不取消选中），方便继续操作
                            self.toast("已调整顺序");
                            self.drag_slots.clear();
                            return true;
                        }
                    }
                }
            }
            return false;
        }
        match intent {
            DropIntent::IntoFolder { fi, .. } => {
                // 先按当前下标记住目标名字：add_to_folder 里源文件夹自动解散会变动下标
                let name = self.lib.folders.get(fi).map(|f| f.name.clone()).unwrap_or_default();
                if self.lib.add_to_folder(fi, &d.path) {
                    self.toast(format!("已移入「{name}」"));
                    self.shelf_edit = false;
                    self.shelf_sel.clear();
                                        return true;
                }
            }
            DropIntent::Merge { target, .. } => {
                if let Some(name) = self.lib.merge_into_new_folder(&d.path, &target) {
                    self.toast(format!("已合并为「{name}」"));
                    self.shelf_edit = false;
                    self.shelf_sel.clear();
                                        return true;
                }
            }
            DropIntent::ReorderBookToFolder { hi } => {
                // 书 ↔ 文件夹：把书 token 移到该文件夹所在的顶层位置（目标被挤向书原来的槽位）。
                let items = self.shelf_items();
                let target_tok = match items.get(hi) {
                    Some(ShelfItem::Folder(fi)) => self.lib.folders.get(*fi).map(|f| format!("F:{}", f.name)),
                    Some(ShelfItem::Book(ei)) => self.lib.entries.get(*ei).map(|e| format!("B:{}", e.path.to_string_lossy())),
                    None => None,
                };
                let drag_tok = format!("B:{}", d.path.to_string_lossy());
                if let (Some(tt), Some(si)) = (
                    target_tok,
                    self.lib.top.iter().position(|t| *t == drag_tok),
                ) {
                    if let Some(ti) = self.lib.top.iter().position(|t| *t == tt) {
                        if si != ti {
                            let tok = self.lib.top.remove(si);
                            let pos = if si < ti {
                                self.lib.top.iter().position(|t| *t == tt).map(|p| p + 1).unwrap_or(self.lib.top.len())
                            } else {
                                self.lib.top.iter().position(|t| *t == tt).unwrap_or(0)
                            };
                            let pos = pos.min(self.lib.top.len());
                            self.lib.top.insert(pos, tok);
                            self.lib.custom = true;
                            self.lib.save_meta();
                            self.toast("已调整顺序");
                            return true;
                        }
                    }
                }
            }
            DropIntent::ReorderBook { hi, ti } => {
                // 被拖动书移到目标书所在的位置：源在目标前 → 插到目标后（目标被挤向源槽位），反之插到目标前。
                let items = self.shelf_items();
                let src_idx = items.iter().position(|it| match it {
                    ShelfItem::Book(ei) => self.lib.entries.get(*ei).is_some_and(|e| e.path == d.path),
                    _ => false,
                });
                if let (Some(si), Some(tp)) = (src_idx, self.lib.entries.get(ti).map(|e| e.path.clone())) {
                    if si != hi && self.lib.reorder_loose_to(&d.path, &tp, si < hi) {
                        // 调整顺序后保留编辑态与选中项（不取消选中）
                        self.toast("已调整顺序");
                        self.drag_slots.clear();
                        return true;
                    }
                }
            }
            DropIntent::None | DropIntent::ReorderFolder { .. } => {}
        }
        false
    }

    fn open_import(&mut self) {
        if self.import.is_none() {
            self.import = Some(crate::importer::ImportUi::new());
        }
        self.view = View::Import;
        self.view_scroll = 0.0;
        self.redraw();
    }

    fn begin_delete(&mut self) {
        if let Some(p) = self.shelf_sel.iter().next().cloned() {
            self.del_return_view = Some(self.view.clone());
            self.del_file = false;
            self.view = View::Delete(p);
            self.redraw();
        }
    }

    pub fn draw_my(&mut self, ui: &mut Ui, st: &Style) {
        let w = ui.w;
        let h = ui.h;
        ui.fill(Color::rgb(0xF5, 0xF6, 0xF8));
        // 顶栏「设置」
        ui.fill_rect(Rect::new(0.0, 0.0, w, TOP_H), SHELF_BLUE);
        ui.text_left("设置", 16.0, TOP_H * 0.5, 20.0, Color::white(), true);

        let body = Rect::new(0.0, TOP_H, w, (h - TOP_H - NAV_H).max(1.0));
        use crate::settings::{SHELF_COLS_MAX, SHELF_COLS_MIN};
        let cols_now = self.settings.shelf_cols.clamp(SHELF_COLS_MIN, SHELF_COLS_MAX);
        let b = crate::budget::current();
        let desktop = !cfg!(target_os = "android");
        let mut rows: Vec<(&str, String, u8)> = vec![
            ("导入本地书籍", "扫描手机里的 EPUB，或按目录勾选导入".to_string(), 0),
            ("阅读设置", "主题 · 字体 · 排版 · 翻页".to_string(), 1),
        ];
        if desktop {
            // 桌面端窗口开关：两个选项并列一行（放在「阅读设置」下方），与阅读弹出设置共用同一份状态。
            rows.push(("", String::new(), 8));
        }
        rows.extend([
            (
                "书架列数",
                format!("当前 {cols_now} 列（{SHELF_COLS_MIN}–{SHELF_COLS_MAX} 列）"),
                6,
            ),
            (
                "内存控制",
                format!(
                    "封面{}M · 插图{}M · 页缓存{}页",
                    b.cover_bytes >> 20,
                    b.img_bytes >> 20,
                    b.page_pages
                ),
                7,
            ),
            ("数据备份", format!("备份目录：{}", crate::settings::backup_display().display()), 2),
            ("字体目录", format!("把 .ttf/.otf 放进：{}", crate::settings::first_fonts_display().display()), 3),
            (
                "存储权限",
                if crate::platform::perm::has_storage_permission() {
                    "已授权（可扫描 / 导入外部目录）".to_string()
                } else {
                    "未授权，点此去系统设置授权".to_string()
                },
                4,
            ),
            ("关于", "Sumire EPUB Reader".to_string(), 5),
        ]);
        // 置顶 / 无边框化 是紧凑开关行（只保留标题 + 开关），比其他行矮；其余行保持 62。
        let row_h_of = |kind: u8| if kind == 8 { 40.0 } else { 62.0 };
        let card_h: f32 = rows.iter().map(|r| row_h_of(r.2)).sum::<f32>() + 8.0;
        let content_h = card_h + 24.0;
        ui.push_clip(body);
        { let mut __sc = self.my_scroll; self.list_scroll(ui, body, content_h, &mut __sc); self.my_scroll = __sc; }
        let mut y = body.y + 12.0 - self.my_scroll;
        let card = Rect::new(12.0, y, w - 24.0, card_h);
        ui.fill_round_rect(card, 12.0, Color::white());
        y += 4.0;
        let line_col = Color::rgb(232, 233, 236);
        for (i, (title, sub, kind)) in rows.iter().enumerate() {
            let rh = row_h_of(*kind);
            let rr = Rect::new(12.0, y, w - 24.0, rh);
            y += rh;
            if *kind == 8 {
                if i > 0 {
                    // 取整到物理可落笔的整数像素，窗口任意缩放下 1px 分隔线都不会因半像素采样消失。
                    ui.fill_rect(Rect::new((rr.x + 16.0).round(), rr.y.round(), (rr.w - 16.0).round(), 1.0), line_col);
                }
                let half = rr.w * 0.5;
                ui.fill_rect(
                    Rect::new((rr.x + half).round(), (rr.y + 8.0).round(), 1.0, (rr.h - 16.0).round()),
                    line_col,
                );
                let opts = [
                    ("置顶", self.settings.top, 0u8, wid("my_top_cell", 0), wid("my_top", 0)),
                    ("无边框化", self.settings.borderless, 1u8, wid("my_borderless_cell", 0), wid("my_borderless", 0)),
                ];
                for (label, on, which, cid, tid) in opts {
                    let cr = Rect::new(rr.x + which as f32 * half, rr.y, half, rr.h);
                    let cresp = ui.hit(cid, cr);
                    if cresp.down {
                        ui.fill_rect(cr, Color::rgba(0, 0, 0, 12));
                    }
                    ui.text_left(label, cr.x + 16.0, cr.cy(), 15.5, Color::rgb(30, 30, 34), false);
                    let tr = Rect::new(cr.right() - 16.0 - 48.0, cr.cy() - 14.0, 48.0, 28.0);
                    let tv = ui.toggle(tid, tr, on, ACCENT);
                    let flip = tv != on || cresp.clicked;
                    if flip {
                        if which == 0 {
                            self.settings.top = !on;
                            self.apply_top();
                        } else {
                            self.settings.borderless = !on;
                            self.apply_window_border();
                        }
                        self.queue_settings_save();
                        self.redraw();
                    }
                }
                continue;
            }
            let id = wid("my_row", i as i64);
            let resp = ui.hit(id, rr);
            if resp.down && *kind != 6 && *kind != 7 {
                ui.fill_rect(rr, Color::rgba(0, 0, 0, 14));
            }
            if i > 0 {
                ui.fill_rect(Rect::new((rr.x + 16.0).round(), rr.y.round(), (rr.w - 16.0).round(), 1.0), line_col);
            }
            ui.text_left(title, rr.x + 16.0, rr.y + 21.0, 16.0, Color::rgb(30, 30, 34), false);
            let sub_w = if *kind == 6 || *kind == 7 { rr.w - 150.0 } else { rr.w - 56.0 };
            let shown = ui.fit_text(sub, sub_w, 12.0, false);
            ui.text_left(&shown, rr.x + 16.0, rr.y + 43.0, 12.0, Color::rgb(128, 132, 140), false);
            if *kind == 6 {
                // 书架列数：行内 `− 3 +` 步进器（免弹窗、立即生效并落盘）
                let sr = Rect::new(rr.right() - 12.0 - 108.0, rr.cy() - 16.0, 108.0, 32.0);
                ui.fill_round_rect(sr, 8.0, Color::rgb(242, 243, 245));
                let bw = 36.0;
                let lr = Rect::new(sr.x, sr.y, bw, sr.h);
                let rr2 = Rect::new(sr.right() - bw, sr.y, bw, sr.h);
                let rl = ui.hit(wid("my_cols_dec", 0), lr);
                let rs = ui.hit(wid("my_cols_inc", 0), rr2);
                let can_dec = cols_now > SHELF_COLS_MIN;
                let can_inc = cols_now < SHELF_COLS_MAX;
                let ink = Color::rgb(60, 62, 68);
                let faint = Color::rgb(196, 198, 204);
                if rl.down && can_dec {
                    ui.fill_round_rect(lr.inset(2.0), 6.0, Color::rgba(0, 0, 0, 18));
                }
                if rs.down && can_inc {
                    ui.fill_round_rect(rr2.inset(2.0), 6.0, Color::rgba(0, 0, 0, 18));
                }
                ui.icon(Icon::Minus, lr.cx(), lr.cy(), 11.0, if can_dec { ink } else { faint }, 1.8);
                ui.icon(Icon::Plus, rr2.cx(), rr2.cy(), 11.0, if can_inc { ink } else { faint }, 1.8);
                ui.text_center(&format!("{cols_now}"), sr.cx(), sr.cy(), 15.0, ink, true);
                if rl.clicked && can_dec {
                    self.settings.shelf_cols = cols_now - 1;
                    self.queue_settings_save();
                    self.shelf_scroll = 0.0;
                    self.shelf_scroll_target = 0.0;
                } else if rs.clicked && can_inc {
                    self.settings.shelf_cols = cols_now + 1;
                    self.queue_settings_save();
                    self.shelf_scroll = 0.0;
                    self.shelf_scroll_target = 0.0;
                }
            } else if *kind == 7 {
                // 内存控制：`− 档位 +` 步进器（自动 / 省内存 / 均衡 / 大内存），即时生效并落盘。
                let mi = self.settings.mem_mode.min(crate::budget::MEM_MODE_COUNT - 1);
                let mode = crate::budget::MemMode::from_u8(mi);
                let sr = Rect::new(rr.right() - 12.0 - 108.0, rr.cy() - 16.0, 108.0, 32.0);
                ui.fill_round_rect(sr, 8.0, Color::rgb(242, 243, 245));
                let bw = 32.0;
                let lr = Rect::new(sr.x, sr.y, bw, sr.h);
                let rr2 = Rect::new(sr.right() - bw, sr.y, bw, sr.h);
                let rl = ui.hit(wid("my_mem_dec", 0), lr);
                let rs = ui.hit(wid("my_mem_inc", 0), rr2);
                let can_dec = mi > 0;
                let can_inc = mi + 1 < crate::budget::MEM_MODE_COUNT;
                let ink = Color::rgb(60, 62, 68);
                let faint = Color::rgb(196, 198, 204);
                if rl.down && can_dec {
                    ui.fill_round_rect(lr.inset(2.0), 6.0, Color::rgba(0, 0, 0, 18));
                }
                if rs.down && can_inc {
                    ui.fill_round_rect(rr2.inset(2.0), 6.0, Color::rgba(0, 0, 0, 18));
                }
                ui.icon(Icon::Minus, lr.cx(), lr.cy(), 11.0, if can_dec { ink } else { faint }, 1.8);
                ui.icon(Icon::Plus, rr2.cx(), rr2.cy(), 11.0, if can_inc { ink } else { faint }, 1.8);
                ui.text_center(mode.label(), sr.cx(), sr.cy(), 13.0, ink, true);
                if rl.clicked && can_dec {
                    self.set_mem_mode(mi - 1);
                    self.queue_settings_save();
                } else if rs.clicked && can_inc {
                    self.set_mem_mode(mi + 1);
                    self.queue_settings_save();
                }
            } else {
                ui.icon(Icon::ChevronRight, rr.right() - 20.0, rr.cy(), 16.0, Color::rgb(170, 174, 180), 1.8);
            }
            if resp.clicked && *kind != 6 && *kind != 7 {
                match *kind {
                    0 => self.open_import(),
                    1 => {
                        self.view = View::Settings;
                        self.settings_sub = 0;
                        self.settings_scroll = 0.0;
                        self.redraw();
                    }
                    2 => {
                        self.backups = Some(crate::settings::backups());
                        self.view = View::Settings;
                        self.settings_sub = 2;
                        self.settings_scroll = 0.0;
                        self.redraw();
                    }
                    3 => {
                        let p = crate::settings::fonts_dirs()
                            .first()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default();
                        self.clip_set(&p);
                        self.toast(format!("已复制路径：{p}"));
                    }
                    4 => {
                        if !crate::platform::perm::has_storage_permission() {
                            crate::platform::perm::request_storage_permission();
                        } else {
                            self.toast("已获得存储权限");
                        }
                    }
                    _ => {
                        self.toast("Sumire EPUB Reader");
                    }
                }
            }
        }
        ui.pop_clip();

        // 底部导航
        let nav = Rect::new(0.0, h - NAV_H, w, NAV_H);
        ui.fill_rect(nav, Color::white());
        ui.fill_rect(Rect::new(0.0, nav.y, w, 1.0), Color::rgb(0xDD, 0xDD, 0xDD));
        let half = w * 0.5;
        let items = [(Icon::Home, "书架"), (Icon::User, "设置")];
        for (i, (ic, label)) in items.iter().enumerate() {
            let cr = Rect::new(i as f32 * half, nav.y, half, NAV_H);
            let resp = ui.hit(wid("shelf_nav", i as i64), cr);
            let col = if i == 1 { ACCENT } else { NAV_OFF };
            ui.icon(*ic, cr.cx(), nav.y + 18.0, 30.0, col, 1.8);
            ui.text_center(label, cr.cx(), nav.y + 44.0, 10.0, col, i == 1);
            if resp.clicked && i == 0 {
                self.shelf_tab = 0;
                self.redraw();
            }
        }
        let _ = st;
    }

    // ---------------- 文件夹页（点书架上的文件夹进入） ----------------

    /// 文件夹页（参考阅读器样式）：
    /// * 顶部约 88dp 半透明暗色区（透出被压暗的书架背景），文件夹名白色 16sp 居中贴在内容区正上方；
    ///   点名字可改名（清空图标 + 确定），点暗色区其它地方 / 系统返回键 → 回书架（不画返回箭头）；
    /// * 内容区 #F3F2EE，与主书架同一套格子几何；书按主书架当前排序逻辑排；滚动与过伸回弹独立；
    /// * 长按书：原地松手弹出编辑顶栏，移动可拖拽换位（其它格子挤出位置动画）。
    pub fn draw_folder_page(&mut self, ui: &mut Ui, st: &Style, name: &str) {
        let w = ui.w;
        let h = ui.h;
        let n_total = match self.lib.folders.iter().find(|f| f.name == name) {
            Some(f) => f.paths.len(),
            None => {
                // 文件夹已在别处被解散（如只剩 1 本自动解除）：直接回主书架并补画本帧
                self.shelf_tap_guard = self.time + 0.38;
                self.view = View::Shelf;
                self.folder_scroll = 0.0;
                self.folder_over = 0.0;
                self.folder_over_anim = false;
                self.folder_edit = false;
                self.folder_rename = None;
                self.folder_rename_focus = false;
                self.folder_bg = None;
                self.folder_frame = None;
                self.shelf_edit_bg = None;
                self.draw_shelf(ui, st);
                return;
            }
        };
        let now = self.time;
        let dt = if ui.input.dt > 0.0 { ui.input.dt } else { 0.016 };
        // 文件夹展开为底部浮层：内容区占页面高度的 80%，上方剩余 20% 整块铺 70% 黑色半透明遮罩，
        // 不留透明区域；文件夹名放在顶部暗色区靠下的位置，拖拽中的书与编辑操作栏绘制在遮罩之上。
        let sheet_h = (h * 0.80).round().clamp(200.0, h);
        let sheet_y = h - sheet_h;
        let top_h = sheet_y;
        let name_cy = (sheet_y - FOLDER_HEADER_H * 0.42).max(TOP_H + 24.0);
        // 背景：把静态书架（清空输入调用，不抢手势）拍成一张全屏快照缓存起来，之后每帧只是 1:1 贴图；
        // 改名输入时连快照都复用现成的，不重画整排封面 —— 打字 / 删除每帧都很轻。
        let sw = ui.surface.width();
        let sh = ui.surface.height();
        let renaming = self.folder_rename.is_some();
        // 改名输入期间快照 key 必须与拍快照(key2)一致，忽略 folder_over 抖动，
        // 否则过伸回弹未归零时每帧 MISS → 逐字重画整页封面导致打字卡顿。
        let frame_key = format!("{name}|{sw}|{sh}|{}|{}|{}", self.folder_scroll.round() as i32, self.folder_edit as u8, if renaming { 0 } else { self.folder_over.round() as i32 });
        let mut frame_hit = false;
        if renaming {
            // 改名时内容区（top_h..h）从不重画、也不会被脏区覆盖，无需每帧把整屏快照
            // memcpy 一遍（高 DPI 下整屏约 4~8MB/帧，是打字卡顿的主因）。
            // 只需命中判定走复用分支：顶部 0..top_h 由下方 folder_bg 贴回并重画输入框。
            frame_hit = self.folder_frame.as_ref().is_some_and(|(k, cw, ch)| {
                *k == frame_key && *cw == sw && *ch == sh
            });
        }
        if !frame_hit {
            let cache_hit = matches!(&self.folder_bg, Some((nm, cw, ch, _)) if nm == name && *cw == sw && *ch == sh);
            if cache_hit && !renaming {
                let pic = self.folder_bg.as_ref().unwrap().3.clone();
                ui.draw_pic(&pic, Rect::new(0.0, 0.0, w, top_h), 0.0, 1.0);
            } else if !renaming {
                // 兜底路径（非点击进入文件夹，如返回键恢复）：画一次静态书架，也只截顶部背景条。
                self.draw_shelf_static(ui, st);
                let top_px = ((top_h / h.max(1.0)) * sh as f32).ceil() as u32;
                let top_px = top_px.clamp(1, sh);
                let bytes = sw as usize * top_px as usize * 4;
                let data = ui.surface.pixels()[..bytes.min(ui.surface.pixels().len())].to_vec();
                let pic = Arc::new(crate::ui::Pic { w: sw, h: top_px, data });
                self.folder_bg = Some((name.to_string(), sw, sh, pic));
            }
        }
        let _ = ui.hit(wid("folder_scrim", 0), Rect::new(0.0, 0.0, w, h));
        if ui.input.press_started {
            self.shelf_lp_done = false;
        }
        let g = shelf_grid(w, self.settings.shelf_cols as usize);

        // ---- 浮层：文件夹页上方 0..top_h 整块铺 70% 黑色半透明遮罩（不留透明区）+ 白色粗体标题；
        // 顶栏编辑操作栏、拖拽浮层都在后面绘制，层级压在遮罩之上。
        if frame_hit {
            // 改名输入中：先用主书架快照把上方整块（含旧遮罩和旧文件夹名）贴回，再重新铺新遮罩。
            if let Some((nm, cw, ch, pic)) = &self.folder_bg {
                if nm == name && *cw == sw && *ch == sh {
                    let pic = pic.clone();
                    ui.push_clip(Rect::new(0.0, 0.0, w, top_h));
                    ui.draw_pic(&pic, Rect::new(0.0, 0.0, w, top_h), 0.0, 1.0);
                    ui.pop_clip();
                }
            }
        }
        ui.fill_rect(Rect::new(0.0, 0.0, w, top_h), Color::rgba(0, 0, 0, 179));
        if self.folder_edit {
            // 编辑态下点顶部暗色遮罩（不含顶栏按钮区）→ 返回主书架并保留共享的操作菜单与选中项，
            // 方便继续选择 / 删除等操作，不必重新长按激活。
            let scrim = ui.hit(wid("folder_edit_scrim", 0), Rect::new(0.0, TOP_H, w, (top_h - TOP_H).max(1.0)));
            if scrim.clicked {
                self.shelf_tap_guard = self.time + 0.20;
                self.view = View::Shelf;
                // 编辑态共享：把文件夹页的编辑态同步回主书架，shelf_sel 不清，继续操作
                self.shelf_edit = self.folder_edit;
                self.folder_edit = false;
                self.folder_frame = None;
                self.folder_scroll = 0.0;
                self.folder_over = 0.0;
                self.folder_over_anim = false;
                self.redraw();
                return;
            }
            let shown = ui.fit_text(name, w - 120.0, 16.0, false);
            ui.text_center(&shown, w * 0.5, name_cy, 16.0, Color::white(), true);
        }
        if !self.folder_edit {
            let cy = name_cy;
            let mut editing = false;
            if let Some((old, mut ed)) = self.folder_rename.take() {
                editing = true;
                let inp_w = 236.0f32.min(w - 130.0);
                let inp = Rect::new(w * 0.5 - inp_w * 0.5, cy - 18.0, inp_w, 36.0);
                let mut sin = *st;
                sin.text = Color::rgb(0x33, 0x33, 0x33);
                sin.card = Color::rgba(255, 255, 255, 240);
                sin.faint = Color::rgb(168, 168, 174);
                sin.accent = ACCENT;
                let was_focus = self.folder_rename_focus;
                // 聚焦时先应用本帧按键/文本再绘制输入框：否则本帧画的是上一帧的 buf，
                // 新字符要等到下一次事件/重绘才出现（搜索栏有 search_dirty 定时补帧所以
                // 不显，改名输入框没有就表现为明显的输入延迟/要等一会儿才显示）。
                if was_focus {
                    ed.handle(&ui.input.keys, &ui.input.text, false);
                    if ed.buf.chars().count() > 10 {
                        let s: String = ed.buf.chars().take(10).collect();
                        ed.set(&s);
                    }
                }
                let (clicked, long_pressed) = ui.text_input_ex(wid("folder_rename_in", 0), inp, &mut ed, "文件夹名称", was_focus, &sin, 16.0);
                if long_pressed {
                    ed.select_all();
                    let (px, py) = (inp.x, inp.bottom() + 4.0);
                    self.open_text_sel(ed.selected_text(), px, py);
                    self.redraw();
                }
                let ok_r = Rect::new(inp.right() + 6.0, inp.y, 34.0, 36.0);
                let ok = ui.icon_button(wid("folder_rename_ok", 0), ok_r, Icon::Check, Color::white(), 20.0);
                let del_r = Rect::new(inp.right() - 30.0, inp.y + 4.0, 28.0, 28.0);
                let del = ui.hit(wid("folder_name_del", 0), del_r);
                ui.fill_circle(del_r.cx(), del_r.cy(), 9.0, if del.down { Color::rgb(150, 152, 158) } else { Color::rgb(186, 188, 194) });
                ui.icon(Icon::Close, del_r.cx(), del_r.cy(), 12.0, Color::white(), 1.8);
                let mut focus = was_focus;
                if clicked {
                    focus = true;
                }
                let mut commit = ok || ui.input.keys.iter().any(|k| matches!(k, crate::ui::Key::Enter));
                let mut cancel = false;
                if ui.input.keys.iter().any(|k| matches!(k, crate::ui::Key::Escape)) {
                    cancel = true;
                    focus = false;
                }
                if del.clicked {
                    ed.set("");
                    focus = true;
                }
                if focus && !del.clicked {
                    if !was_focus {
                        // 本帧点击输入框才获得焦点：补处理一次并请求下一帧刷新内容/边框
                        ed.handle(&ui.input.keys, &ui.input.text, false);
                        if ed.buf.chars().count() > 10 {
                            let s: String = ed.buf.chars().take(10).collect();
                            ed.set(&s);
                        }
                        self.redraw();
                    }
                    // 候选窗固定在输入框左端：每打一个字都重设 IME 候选窗位置会调用 Win32
                    // set_ime_cursor_area，真实输入法下每键一次足以造成明显卡顿；固定位置靠去重避免。
                    self.ime_want = Some(Pos { x: inp.x + 16.0, y: inp.bottom() });
                    // 拖动柄改变选区后，浮窗复制的是当前选区而非初始全选文本
                    self.sync_text_sel(ed.selected_text());
                }
                // 点输入框以外任意处：先提交改名（不直接退出文件夹）
                if ui.input.press_started
                    && !inp.contains(ui.input.press_pos)
                    && !del_r.contains(ui.input.press_pos)
                    && !ok_r.contains(ui.input.press_pos)
                {
                    commit = true;
                }
                if commit {
                    let clean: String = ed.buf.trim().chars().take(10).collect();
                    if clean == old {
                        // 没改动：直接收起输入
                    } else if let Some(new) = self.lib.rename_folder(&old, &clean) {
                        if matches!(&self.view, View::Folder(nm) if nm == &old) {
                            self.view = View::Folder(new.clone());
                        }
                        self.toast(format!("已改名为「{new}」"));
                    } else if clean.is_empty() {
                        self.toast("文件夹名称不能为空");
                    } else {
                        self.toast("已有同名文件夹");
                    }
                    self.folder_rename = None;
                    self.folder_rename_focus = false;
                    self.redraw();
                } else if cancel {
                    self.folder_rename = None;
                    self.folder_rename_focus = false;
                    self.redraw();
                } else {
                    self.folder_rename = Some((old, ed));
                    self.folder_rename_focus = focus;
                }
            }
            if !editing {
                let shown_name = ui.fit_text(name, w - 120.0, 16.0, false);
                let nw = ui.text_w(&shown_name, 16.0, false);
                let name_r = Rect::new(w * 0.5 - nw * 0.5 - 18.0, cy - 19.0, nw + 36.0, 38.0);
                // 先注册外层「点文件夹外返回」（浮层以上的背景区域），再注册名字（后注册在上层，名字点击优先）
                let outer = ui.hit(wid("folder_outer", 0), Rect::new(0.0, 0.0, w, top_h));
                let nr = ui.hit(wid("folder_name", 0), name_r);
                if nr.down {
                    ui.fill_round_rect(name_r, 8.0, Color::rgba(255, 255, 255, 26));
                }
                ui.text_center(&shown_name, w * 0.5, cy, 16.0, Color::white(), true);
                if nr.clicked {
                    // 记下命中标记即可：改名期间内容区保持上一帧像素、只重画顶部输入条，
                    // 不拍整屏快照（避免进入改名时一次 7MB 拷贝 + 每帧整屏 memcpy）。
                    let (sw2, sh2) = ui.surface.size();
                    let key2 = format!("{name}|{sw2}|{sh2}|{}|0|0", self.folder_scroll.round() as i32);
                    self.folder_frame = Some((key2, sw2, sh2));
                    let mut e = crate::ui::Edit::default();
                    e.set(name);
                    self.folder_rename = Some((name.to_string(), e));
                    self.folder_rename_focus = true;
                    self.ime_want = Some(Pos { x: w * 0.5, y: cy + 22.0 });
                    self.redraw();
                } else if outer.clicked {
                    // 点文件夹外（顶部区域）→ 返回书架，留防误触时间避免连点落到书籍上
                    self.shelf_tap_guard = self.time + 0.20;
                    self.view = View::Shelf;
                    // 编辑态共享：文件夹页是否在编辑态，返回后同步到主书架
                    self.shelf_edit = self.folder_edit;
                    self.folder_edit = false;
                    self.folder_scroll = 0.0;
                    self.folder_over = 0.0;
                    self.folder_over_anim = false;
                    self.folder_frame = None;
                    self.folder_rename = None;
                    self.folder_rename_focus = false;
                    self.redraw();
                    return;
                }
            }
        }
        // 内容区
        let bottom_bar = if self.folder_edit { NAV_H } else { 0.0 };
        let content = Rect::new(0.0, top_h, w, (h - top_h - bottom_bar).max(1.0));
        if frame_hit {
            // 改名输入中：封面区直接复用上一帧完整画面（封面不消失、每帧只画输入框，打字不卡）
            if n_total == 0 {
                ui.fill_rect(content, Color::rgb(0xF3, 0xF2, 0xEE));
                ui.text_center("这个文件夹还是空的", w * 0.5, content.y + 120.0, 14.0, Color::rgb(0x99, 0x99, 0x99), false);
            }
            return;
        }
        ui.fill_rect(content, Color::rgb(0xF3, 0xF2, 0xEE));
        ui.fill_rect(Rect::new(0.0, top_h, w, 1.0), Color::rgb(0xDD, 0xDD, 0xDD));
        if n_total == 0 && self.folder_rename.is_none() {
            ui.text_center("这个文件夹还是空的", w * 0.5, content.y + 120.0, 14.0, Color::rgb(0x99, 0x99, 0x99), false);
            return;
        }
        let mut entries: Vec<Entry> = self.lib.folder_entries_sorted(name);
        let n = entries.len();
        if n == 0 {
            return;
        }
        // 后台预缩整个文件夹的整尺寸封面：之后回主书架画文件夹格时，小缩略图可直接从缓存大图
        // 内存缩放（或直接命中），不必在返回那一帧同步读盘解 JPEG。
        // 每帧对 64 本重复拼 key / 加锁没有意义：同一文件夹同一物理尺寸只投递一次（可见格仍按需补投）。
        let sched_same = matches!(&self.folder_sched_key, Some((n, cw, ch)) if n == name && *cw == sw && *ch == sh);
        if !sched_same {
            for e in entries.iter().take(64) {
                self.schedule_cover(e, g.cover_w, g.cover_h);
            }
            self.folder_sched_key = Some((name.to_string(), sw, sh));
        }
        let rows = (n + g.cols - 1) / g.cols;
        let content_h = rows as f32 * g.cell_h + GRID_PAD * 2.0 + GRID_GAP;
        let max_scroll = (content_h - content.h).max(0.0);
        if !self.folder_over_anim {
            self.folder_scroll = self.folder_scroll.clamp(0.0, max_scroll);
        }
        ui.push_clip(content);
        // 滚动 + 过伸回弹（与主书架同一套橡皮筋，但用独立的 folder_* 状态，互不干扰）
        const OVER_CAP: f32 = 110.0;
        let sresp = ui.hit(wid("folder_scroll", 0), content);
        let inh = &*ui.input;
        let press_in_content = inh.press_pos.y >= content.y
            && inh.press_pos.y <= content.bottom()
            && inh.press_pos.x >= 0.0
            && inh.press_pos.x <= w;
        let dragging = self.shelf_drag.is_none()
            && inh.down
            && inh.active_moved
            && (sresp.dragging || (press_in_content && !self.folder_edit));
        if dragging {
            if self.shelf_press.is_some() {
                self.shelf_press = None;
            }
            let dy = if sresp.dragging { sresp.drag_dy } else { inh.move_delta.1 };
            if self.folder_over_anim {
                let d = self.folder_over.abs().min(OVER_CAP - 0.5);
                self.folder_over_from = OVER_CAP * d / (OVER_CAP - d);
                self.folder_over_anim = false;
            }
            let nd = self.folder_scroll - dy;
            let back_pull = (self.folder_over > 0.01 && dy < 0.0) || (self.folder_over < -0.01 && dy > 0.0);
            if self.folder_over.abs() > 0.01 && !back_pull && nd >= 0.0 && nd <= max_scroll {
                // 手指没动或仍朝过伸方向：保持当前过伸
            } else if self.folder_over > 0.01 && back_pull {
                let used = dy.abs().min(self.folder_over_from);
                self.folder_over_from -= used;
                self.folder_over = if self.folder_over_from > 0.05 { rubber(self.folder_over_from, OVER_CAP) } else { 0.0 };
                self.folder_scroll = if self.folder_over > 0.05 { 0.0 } else { self.folder_over_from = 0.0; (-dy - used).max(0.0) };
            } else if self.folder_over < -0.01 && back_pull {
                let used = dy.abs().min(self.folder_over_from);
                self.folder_over_from -= used;
                self.folder_over = if self.folder_over_from > 0.05 { -rubber(self.folder_over_from, OVER_CAP) } else { 0.0 };
                self.folder_scroll = if self.folder_over < -0.05 { max_scroll } else { self.folder_over_from = 0.0; (max_scroll - (dy - used)).max(0.0) };
            } else if nd < 0.0 {
                self.folder_over_from = (self.folder_over_from - nd).min(420.0);
                self.folder_over = rubber(self.folder_over_from, OVER_CAP);
                self.folder_scroll = 0.0;
            } else if nd > max_scroll {
                self.folder_over_from = (self.folder_over_from + nd - max_scroll).min(420.0);
                self.folder_over = -rubber(self.folder_over_from, OVER_CAP);
                self.folder_scroll = max_scroll;
            } else {
                self.folder_over_from = 0.0;
                self.folder_over = 0.0;
                self.folder_scroll = nd;
            }
        } else {
            if sresp.hover && inh.scroll.abs() > 0.01 {
                self.folder_scroll = (self.folder_scroll - inh.scroll).clamp(0.0, max_scroll);
            }
            if !self.folder_over_anim && self.folder_over.abs() > 0.01 && !inh.down {
                self.folder_over_anim = true;
                self.folder_over_t0 = now;
                self.folder_over_from = self.folder_over;
            }
        }
        let mut sy = content.y + GRID_PAD - self.folder_scroll + self.folder_over;
        // 拖拽：跟手浮层、贴边自动滚、悬停其它书 → 挤出位置；拖到顶部暗色区松手 → 移出文件夹
        let mut drag_to: Option<usize> = None;
        let mut drag_out = false;
        if let Some(mut d) = self.shelf_drag.take() {
            let ptr = inh.ptr;
            // 与主书架同一套门槛：拿起后先等防误触计时（约 80ms）再允许判定为拖动，
            // 避免文件夹内刚长按拿起时轻微移动就触发排序/移出。
            d.lift = (d.lift + dt / 0.16).min(1.0);
            let nx = ptr.x - d.off_x;
            let ny = ptr.y - d.off_y;
            // 同主书架：相对拿起瞬间的累计位移超过 16dp 才算真正拖动，慢速多步拖拽也能触发排序。
            if (nx - d.start_x).abs() + (ny - d.start_y).abs() > 16.0 && d.lift >= 0.5 {
                d.moved = true;
            }
            d.x = nx;
            d.y = ny;
            if ptr.y < content.y + 48.0 {
                self.folder_scroll = (self.folder_scroll - 340.0 * dt).clamp(0.0, max_scroll);
            } else if ptr.y > content.bottom() - 48.0 {
                self.folder_scroll = (self.folder_scroll + 340.0 * dt).clamp(0.0, max_scroll);
            }
            sy = content.y + GRID_PAD - self.folder_scroll + self.folder_over;
            if d.moved && ptr.y < content.y {
                drag_out = true;
            }
            if d.moved && !drag_out {
                // 目标格带约 10dp 外扩容差：落在格间缝隙或边缘附近也能吸附到最近一格，
                // 2 号位往 1 号位慢速回拖时不会因为略偏一点就判成没有目标。
                let mut best: Option<(usize, f32)> = None;
                for i in 0..n {
                    if entries[i].path == d.path {
                        continue;
                    }
                    let col = i % g.cols;
                    let row = i / g.cols;
                    let cell = Rect::new(
                        GRID_PAD + col as f32 * (g.cell_w + GRID_GAP),
                        sy + row as f32 * (g.cell_h + GRID_GAP),
                        g.cell_w,
                        g.cell_h,
                    );
                    let dx = (cell.x - ptr.x).max(0.0).max(ptr.x - cell.right());
                    let dy = (cell.y - ptr.y).max(0.0).max(ptr.y - cell.bottom());
                    let dist = (dx * dx + dy * dy).sqrt();
                    if dist <= 10.0 && best.map_or(true, |(_, bd)| dist < bd) {
                        best = Some((i, dist));
                    }
                }
                drag_to = best.map(|(i, _)| i);
            }
            if inh.down && !inh.released {
                self.shelf_drag = Some(d);
            } else {
                let on_source = Rect::new(d.x, d.y, d.w, d.h).contains(crate::ui::pos(ptr.x, ptr.y));
                let weak = !d.moved || (!drag_out && drag_to.is_none() && on_source);
                if weak && !self.folder_edit {
                    // 没动就松手（或只是轻微抖动后仍在原格）：进入编辑态并选中这本
                    self.folder_edit = true;
                    self.folder_edit_at = now;
                    self.shelf_sel.clear();
                                        self.shelf_sel.insert(d.path.clone());
                } else if drag_out {
                    // 拖到顶部暗色区（文件夹外）松手：把书移出文件夹、放回主书架最前，
                    // 并**直接返回主书架且选中这本被移出的书**（不选中文件夹）。
                    // 文件夹只剩 1 本时 Library 会自动解散，剩余那本顶替原文件夹槽位。
                    if self.lib.remove_from_folder(name, &d.path) {
                        let still_exists = self.lib.folders.iter().any(|f| f.name == name);
                        if !still_exists {
                            self.toast("文件夹只剩一本，已自动解散并放回主书架");
                        } else {
                            self.toast("已移出文件夹，放回主书架");
                        }
                        self.folder_frame = None;
                        self.folder_bg = None;
                        self.shelf_edit_bg = None;
                        self.folder_rename = None;
                        self.folder_rename_focus = false;
                        self.folder_scroll = 0.0;
                        self.folder_over = 0.0;
                        self.folder_over_anim = false;
                        self.folder_edit = false;
                        self.shelf_drag = None;
                        self.shelf_press = None;
                        self.drag_slots.clear();
                        self.shelf_lp_done = true;
                        self.shelf_tap_guard = self.time + 0.38;
                        self.shelf_edit = true;
                        self.shelf_edit_at = now;
                        self.shelf_sel.clear();
                        self.shelf_sel.insert(d.path.clone());
                                                self.view = View::Shelf;
                        self.redraw();
                        // 此刻仍在 draw_folder_page 的 ui.push_clip(content) 内：
                        // 必须先弹出裁切，否则 draw_shelf 的顶栏/上半书格被 content 裁掉，
                        // 只剩 ui.fill(SHELF_BG) 的白色铺满上半屏，看起来像遮罩没关掉。
                        ui.pop_clip();
                        self.draw_shelf(ui, st);
                        return;
                    }
                } else if d.moved {
                    if let (Some(si), Some(ti)) = (entries.iter().position(|e| e.path == d.path), drag_to) {
                        if si != ti {
                            let tp = entries[ti].path.clone();
                            if self.lib.reorder_in_folder(name, &d.path, &tp, si < ti) {
                                self.toast("已调整顺序");
                                // 立即换成新顺序重画本帧，避免松手那一帧闪一下旧位置
                                entries = self.lib.folder_entries_sorted(name);
                                // 调整顺序后保留编辑态与选中项，不取消选中
                                self.folder_frame = None;
                            }
                        }
                    }
                }
                self.drag_slots.clear();
                self.shelf_lp_done = true;
                self.redraw();
            }
        }
        let dragging_active = self.shelf_drag.is_some();
        if dragging_active {
            let src_idx = self.shelf_drag.as_ref().and_then(|d| entries.iter().position(|e| e.path == d.path));
            self.update_drag_slots(n, src_idx, drag_to, g.cols, g.cell_w, g.cell_h, dt);
        } else if !self.drag_slots.is_empty() {
            self.drag_slots.clear();
        }
        let mut clicked: Option<PathBuf> = None;
        let mut pressed: Option<ShelfPress> = None;
        for row in 0..rows {
            for col in 0..g.cols {
                let i = row * g.cols + col;
                if i >= n {
                    break;
                }
                let (dx_slot, dy_slot) = if dragging_active && self.drag_slots.len() == n && i < self.drag_slots.len() {
                    (self.drag_slots[i].0, self.drag_slots[i].1)
                } else {
                    (col as f32 * (g.cell_w + GRID_GAP), row as f32 * (g.cell_h + GRID_GAP))
                };
                let dcell = Rect::new(GRID_PAD + dx_slot, sy + dy_slot, g.cell_w, g.cell_h);
                if dcell.y + g.cell_h < content.y - 4.0 || dcell.y > content.bottom() + 4.0 {
                    continue;
                }
                let cell = Rect::new(
                    GRID_PAD + col as f32 * (g.cell_w + GRID_GAP),
                    sy + row as f32 * (g.cell_h + GRID_GAP),
                    g.cell_w,
                    g.cell_h,
                );
                let resp = ui.hit(wid("folder_cell", i as i64), cell);
                let click_ok = resp.clicked && !self.shelf_lp_done && !dragging_active;
                if resp.clicked {
                    self.shelf_lp_done = false;
                }
                let is_src = self.shelf_drag.as_ref().is_some_and(|d| d.path == entries[i].path);
                if !is_src {
                    self.draw_shelf_cell(ui, &entries[i], dcell, &g, drag_to == Some(i), false, None);
                }
                if click_ok {
                    clicked = Some(entries[i].path.clone());
                }
                if ui.input.press_started && resp.hover && self.shelf_drag.is_none() {
                    pressed = Some(ShelfPress {
                        path: entries[i].path.clone(),
                        folder: None,
                        t0: now,
                        pos: ui.input.ptr,
                        cell,
                    });
                }
            }
        }
        if let Some(pr) = pressed {
            self.shelf_press = Some(pr);
        }
        if let Some(p) = clicked {
            self.shelf_press = None;
            if self.folder_edit {
                if now - self.folder_edit_at > 0.25 {
                    if self.shelf_sel.contains(&p) {
                        self.shelf_sel.remove(&p);
                        // 同主书架：取消到 0 本仍保留操作栏，只由 ✓ 退出。
                    } else {
                        self.shelf_sel.insert(p);
                    }
                }
            } else {
                self.open_path(&p);
                ui.pop_clip();
                return;
            }
        }
        ui.pop_clip();
        // 拖拽浮层：注销后裁剪之外再画——拖出文件夹时能覆盖在主书架之上，
        // 但随后绘制的长按编辑操作栏仍压在它上面。
        if let Some(d) = self.shelf_drag.clone() {
            let cell = Rect::new(d.x, d.y, d.w, d.h);
            ui.fill_round_rect(Rect::new(cell.x + 2.0, cell.y + 4.0, cell.w, cell.h), 2.0, Color::rgba(0, 0, 0, 36));
            if let Some(e) = self.lib.entry_of(&d.path).cloned() {
                self.draw_shelf_cell(ui, &e, cell, &g, false, false, None);
            }
            if d.moved && (drag_out || drag_to.is_some()) {
                let hint = if drag_out { "松手移出文件夹" } else { "松手调整顺序" };
                let hw = ui.text_w(hint, 13.0, false) + 28.0;
                let hr = Rect::new((w - hw) * 0.5, content.bottom() - 44.0, hw, 32.0);
                ui.fill_round_rect(hr, 16.0, Color::rgba(34, 34, 38, 215));
                ui.text_center(hint, hr.cx(), hr.cy(), 13.0, Color::white(), false);
            }
        }

        let mut edit_done_now = false;
        // 编辑态顶栏 / 底栏（与主书架编辑态相同布局，操作范围为文件夹内的书）
        if self.folder_edit {
            ui.fill_rect(Rect::new(0.0, 0.0, w, TOP_H), SHELF_BLUE);
            let done = Rect::new(4.0, 4.0, 48.0, 48.0);
            if ui.icon_button(wid("folder_done", 0), done, Icon::Check, Color::white(), 24.0) {
                // 编辑态共享：在文件夹页点 ✓ 收起操作栏时，主书架的编辑态一并收起
                self.folder_edit = false;
                self.shelf_edit = false;
                self.shelf_sel.clear();
                self.folder_frame = None;
                edit_done_now = true;
                // 立即补一帧：否则点击在绘制尾段才生效，要等下一次鼠标事件才刷新，体感「按 ✓ 很慢」。
                self.redraw();
            }
            let mut right = w - 4.0;
            if !edit_done_now {
            for (i, ic) in [Icon::Trash, Icon::Folder, Icon::Info].iter().enumerate() {
                let br = Rect::new(right - 48.0, 4.0, 48.0, 48.0);
                if ui.icon_button(wid("folder_edit_act", i as i64), br, *ic, Color::white(), 24.0) {
                    match i {
                        0 => self.begin_delete(),
                        1 => {
                            if self.shelf_sel.is_empty() {
                                self.toast("请先选择要移动的书");
                            } else {
                                self.move_back_folder = Some(name.to_string());
                                self.view = View::MoveTo;
                                self.view_scroll = 0.0;
                                self.redraw();
                            }
                        }
                        _ => {
                            let list: Vec<PathBuf> = entries
                                .iter()
                                .filter(|e| self.shelf_sel.contains(&e.path))
                                .map(|e| e.path.clone())
                                .collect();
                            if !list.is_empty() {
                                self.open_detail(list);
                            } else {
                                self.toast("请先选择要查看详情的书");
                            }
                        }
                    }
                }
                right -= 48.0;
            }
            let nav = Rect::new(0.0, h - NAV_H, w, NAV_H);
            ui.fill_rect(nav, Color::white());
            ui.fill_rect(Rect::new(0.0, nav.y, w, 1.0), Color::rgb(0xDD, 0xDD, 0xDD));
            // 已选 N 本 / 删除 / 移动与主书架共享 shelf_sel；只有「全选」针对当前文件夹
            let n_sel = self.shelf_sel.len();
            let all = entries.iter().all(|e| self.shelf_sel.contains(&e.path)) && n > 0;
            let sel_r = Rect::new(8.0, nav.y, 96.0, NAV_H);
            let col = Color::rgb(0x65, 0xA7, 0xFF);
            if ui.text_button(wid("folder_selall", 0), sel_r, if all { "取消全选" } else { "全选" }, col, Color::rgba(0, 0, 0, 12), 16.0, false) {
                if all {
                    for e in entries.iter() {
                        self.shelf_sel.remove(&e.path);
                    }
                } else {
                    self.shelf_sel.extend(entries.iter().map(|e| e.path.clone()));
                }
            }
            ui.text_center(&format!("已选 {n_sel} 本"), w * 0.5, nav.cy(), 15.0, Color::rgb(0x33, 0x33, 0x33), false);
            let del_r = Rect::new(w - 8.0 - 96.0, nav.y, 96.0, NAV_H);
            let na_off = Color::rgb(0xBB, 0xBE, 0xC4);
            if ui.text_button(wid("folder_del", 0), del_r, "删除", if n_sel > 0 { Color::rgb(0xE8, 0x55, 0x4D) } else { na_off }, Color::rgba(0, 0, 0, 12), 16.0, false) && n_sel > 0 {
                self.begin_delete();
            }
            }
        }
        }

    // ---------------- 排序方式（整屏） ----------------

    pub fn draw_sort(&mut self, ui: &mut Ui, st: &Style) {
        self.screen_bg(ui, st);
        self.top_bar(ui, "排序方式", st.panel, st.text, &[]);
        let modes = [SortMode::Recent, SortMode::Title, SortMode::Added, SortMode::Manual];
        let w = ui.w;
        let mut y = TOP_H + 12.0;
        ui.fill_round_rect(Rect::new(12.0, y, w - 24.0, modes.len() as f32 * 56.0 + 8.0), 12.0, Color::white());
        y += 4.0;
        for (i, m) in modes.iter().enumerate() {
            let r = Rect::new(12.0, y + i as f32 * 56.0, w - 24.0, 56.0);
            let resp = ui.hit(wid("sort_row", i as i64), r);
            if i > 0 {
                ui.fill_rect(Rect::new(r.x + 16.0, r.y, r.w - 16.0, 0.5), Color::rgb(232, 233, 236));
            }
            ui.text_left(m.name(), r.x + 16.0, r.cy(), 16.0, Color::rgb(30, 30, 34), false);
            if self.lib.sort == *m {
                ui.icon(Icon::Check, r.right() - 24.0, r.cy(), 18.0, ACCENT, 2.2);
            }
            if resp.clicked {
                self.lib.set_sort(*m);
                self.view = View::Shelf;
                self.shelf_scroll = 0.0;
                self.shelf_scroll_target = 0.0;
                self.redraw();
            }
        }
        ui.text_left("也可以直接长按拖动调整顺序（不会改变这里的排序方式）；切换排序方式后手动顺序会清除。", 20.0, y + modes.len() as f32 * 56.0 + 22.0, 12.0, st.dim, false);
    }

    /// 打开书籍详情浮窗：记录书单 / 起始下标，清掉上一张背景快照（下一帧拍当前书架编辑态）。
    fn open_detail(&mut self, list: Vec<PathBuf>) {
        let Some(first) = list.first().cloned() else {
            return;
        };
        self.detail_list = list;
        self.detail_idx = 0;
        self.detail_swipe_on = false;
        self.detail_swipe_dx = 0.0;
        self.detail_anim = false;
        self.detail_anim_target = None;
        self.detail_t0 = self.time;
        self.detail_bg = None;
        self.view = View::Detail(first);
        self.view_scroll = 0.0;
        self.redraw();
    }

    // ---------------- 移动到（书 / 文件夹 / 新建文件夹） ----------------

    /// 参考阅读器「移动到」：把编辑态选中的书放回主书架、放进某个已有文件夹，或全部归入一个新建文件夹。
    pub fn draw_move_to(&mut self, ui: &mut Ui, st: &Style) {
        self.screen_bg(ui, st);
        self.top_bar(ui, "移动到", st.panel, st.text, &[]);
        let w = ui.w;
        let h = ui.h;
        let sel: Vec<PathBuf> = self.lib.entries.iter().filter(|e| self.shelf_sel.contains(&e.path)).map(|e| e.path.clone()).collect();
        let n = sel.len();
        let mut rows: Vec<(String, String, u8)> = Vec::new();
        rows.push(("主书架".to_string(), "把选中的书移出文件夹、放回主书架".to_string(), 0));
        for f in &self.lib.folders {
            rows.push((f.name.clone(), format!("文件夹 · {} 本书", f.paths.len()), 1));
        }
        rows.push(("新建文件夹".to_string(), format!("把选中的 {n} 本书归入一个新文件夹"), 2));
        let body = Rect::new(0.0, TOP_H, w, (h - TOP_H).max(1.0));
        ui.push_clip(body);
        let content_h = rows.len() as f32 * 62.0 + 24.0;
        { let mut __sc = self.view_scroll; self.list_scroll(ui, body, content_h, &mut __sc); self.view_scroll = __sc; }
        let y0 = body.y + 12.0 - self.view_scroll;
        let card = Rect::new(16.0, y0, w - 32.0, rows.len() as f32 * 62.0);
        ui.fill_round_rect(card, 12.0, Color::white());
        let mut act: Option<usize> = None;
        for (i, (title, sub, kind)) in rows.iter().enumerate() {
            let rr = Rect::new(card.x, card.y + i as f32 * 62.0, card.w, 62.0);
            let resp = ui.hit(wid("move_row", i as i64), rr);
            if resp.down {
                ui.fill_rect(rr, Color::rgba(0, 0, 0, 14));
            }
            if i > 0 {
                ui.fill_rect(Rect::new(rr.x + 16.0, rr.y, rr.w - 16.0, 0.5), Color::rgb(232, 233, 236));
            }
            ui.text_left(title, rr.x + 16.0, rr.y + 21.0, 16.0, Color::rgb(30, 30, 34), false);
            let shown = ui.fit_text(sub, rr.w - 56.0, 12.0, false);
            ui.text_left(&shown, rr.x + 16.0, rr.y + 43.0, 12.0, Color::rgb(128, 132, 140), false);
            match kind {
                2 => {
                    ui.icon(Icon::Plus, rr.right() - 24.0, rr.cy(), 16.0, ACCENT, 2.0);
                }
                1 => {
                    ui.icon(Icon::ChevronRight, rr.right() - 20.0, rr.cy(), 16.0, Color::rgb(170, 174, 180), 1.8);
                }
                _ => {
                    ui.icon(Icon::Check, rr.right() - 20.0, rr.cy(), 16.0, Color::rgb(170, 174, 180), 1.8);
                }
            }
            if resp.clicked {
                act = Some(i);
            }
        }
        ui.pop_clip();
        if let Some(i) = act {
            if sel.is_empty() {
                self.toast("请先选择要移动的书");
                return;
            }
            match rows[i].2 {
                0 => {
                    // 先记下每本书原来所在的文件夹：前一本书移出导致文件夹自动解散时，
                    // 剩余那本已经被一并放回主书架（顶替原文件夹槽位），也要计入已移出。
                    let targets: Vec<(PathBuf, String)> = sel
                        .iter()
                        .filter_map(|p| {
                            self.lib
                                .folder_of_book(p)
                                .and_then(|fi| self.lib.folders.get(fi).map(|f| (p.clone(), f.name.clone())))
                        })
                        .collect();
                    let mut moved = 0usize;
                    for (p, fname) in targets {
                        if self.lib.folders.iter().any(|f| f.name == fname) {
                            if self.lib.remove_from_folder(&fname, &p) {
                                moved += 1;
                            }
                        } else {
                            moved += 1;
                        }
                    }
                    if moved > 0 {
                        self.toast(format!("已把 {moved} 本书移回主书架"));
                    } else {
                        self.toast("选中的书已经在主书架");
                    }
                }
                1 => {
                    let fname = rows[i].0.clone();
                    let mut moved = 0usize;
                    for p in &sel {
                        // 每次按名字重新查找：源文件夹自动解散后 folders 下标会变化。
                        if let Some(fi) = self.lib.folders.iter().position(|f| f.name == fname) {
                            if self.lib.add_to_folder(fi, p) {
                                moved += 1;
                            }
                        }
                    }
                    self.toast(format!("已把 {moved} 本书移入「{fname}」"));
                }
                _ => {
                    if let Some(name) = self.lib.create_folder_from(&sel) {
                        self.toast(format!("已新建文件夹「{name}」并归入 {} 本书", sel.len()));
                    }
                }
            }
            self.shelf_edit = false;
            self.folder_edit = false;
            self.shelf_sel.clear();
                        self.folder_frame = None;
            self.folder_bg = None;
            self.move_back_folder = None;
            self.view = View::Shelf;
            self.view_scroll = 0.0;
            self.redraw();
        }
    }

    // ---------------- 书籍详情（参考阅读器BookDetailFrameLayout 浮窗） ----------------

    /// 1:1 还原手册 §6：居中白卡片（宽 430dp、高约 310dp、角 2dp）、外部 50% 压暗、
    /// 左 92×125 封面 + 「自定义封面」、右 18sp 书名 + 三行 14sp 信息（标签 #AAAAAA / 值 #666666）、
    /// #E5E4E0 圆角位置条、底部 `1 / N` 分页；多本选中时在卡片上左右滑切换。
    pub fn draw_detail(&mut self, ui: &mut Ui, _st: &Style, path: &PathBuf) {
        let w = ui.w;
        let h = ui.h;
        // 卡片外点击 = 关闭浮窗：在画任何详情内容之前判定；关闭当帧直接补画主书架，
        // 避免先贴出白卡片、又因没有下一帧刷新而停在「空白浮窗卡一会儿」。
        let scrim = ui.hit(wid("detail_scrim", 0), Rect::new(0.0, 0.0, w, h));
        // 打开浮窗的那一次点击还在这一帧的 hit 状态里，刚打开的 0.05s 内屏蔽遮罩点击
        if scrim.clicked && self.time - self.detail_t0 > 0.05 {
            self.detail_swipe_on = false;
            self.detail_swipe_dx = 0.0;
            self.detail_anim = false;
            self.detail_anim_target = None;
            self.detail_bg = None;
            self.shelf_tap_guard = self.time + 0.38;
            self.view = View::Shelf;
            self.redraw();
            self.draw_shelf(ui, _st);
            return;
        }
        // 背景：书架（编辑态）整屏压暗 50%。首次打开时拍一张整帧快照并缓存，之后每帧只贴图：
        // ① 弹出快很多（不再每帧重画整排封面 / 重查排序）；② 底层书格不再注册点击，点空白关浮窗不会误触书籍。
        let (sw, sh) = (ui.surface.width(), ui.surface.height());
        let bg_hit = matches!(&self.detail_bg, Some((bw, bh, _)) if *bw == sw && *bh == sh);
        if bg_hit {
            let pic = self.detail_bg.as_ref().unwrap().2.clone();
            ui.draw_pic(&pic, Rect::new(0.0, 0.0, w, h), 0.0, 1.0);
        } else {
            self.draw_shelf(ui, _st);
            let pic = Arc::new(crate::ui::Pic { w: sw, h: sh, data: ui.surface.pixels().to_vec() });
            self.detail_bg = Some((sw, sh, pic));
        }
        ui.fill_rect(Rect::new(0.0, 0.0, w, h), Color::rgba(0, 0, 0, 128));

        let card_w = (w - 50.0).min(430.0).max(120.0);
        let card_h = 310.0_f32.min(h - 24.0).max(120.0);
        let card = Rect::new((w - card_w) * 0.5, (h - card_h) * 0.5, card_w, card_h);
        ui.fill_round_rect(card, 2.0, Color::white());

        // 多本选中时的书单（没有记录就退回单本）
        if self.detail_list.is_empty() {
            self.detail_list.push(path.clone());
            self.detail_idx = 0;
        }
        if self.detail_idx >= self.detail_list.len() {
            self.detail_idx = self.detail_list.len() - 1;
        }
        let n = self.detail_list.len();
        if self.lib.entry_of(&self.detail_list[self.detail_idx]).is_none() {
            self.detail_bg = None;
            self.shelf_tap_guard = self.time + 0.38;
            self.view = View::Shelf;
            self.redraw();
            self.draw_shelf(ui, _st);
            return;
        }

        // 卡片内横滑切页（多本时）：累计位移跟手，松手过 40dp 切相邻页，并做平滑过渡动画。
        let swipe = ui.hit(wid("detail_swipe", 0), card);
        if !self.detail_anim {
            if n > 1 {
                if swipe.down && !self.detail_swipe_on {
                    self.detail_swipe_on = true;
                    self.detail_swipe_dx = 0.0;
                }
                if self.detail_swipe_on {
                    if swipe.dragging {
                        self.detail_swipe_dx += swipe.drag_dx;
                    }
                    // 已到首/尾：对应方向不给拖动位移，避免露出空白
                    if (self.detail_swipe_dx < 0.0 && self.detail_idx + 1 >= n)
                        || (self.detail_swipe_dx > 0.0 && self.detail_idx == 0)
                    {
                        self.detail_swipe_dx = 0.0;
                    }
                    let lim = card_w * 0.5;
                    self.detail_swipe_dx = self.detail_swipe_dx.clamp(-lim, lim);
                    if !ui.input.down {
                        let dx = self.detail_swipe_dx;
                        self.detail_swipe_on = false;
                        let target = if dx <= -40.0 && self.detail_idx + 1 < n {
                            Some(self.detail_idx + 1)
                        } else if dx >= 40.0 && self.detail_idx > 0 {
                            Some(self.detail_idx - 1)
                        } else {
                            None
                        };
                        self.detail_anim = true;
                        self.detail_anim_from = dx;
                        self.detail_anim_target = target;
                        self.detail_anim_to = match target {
                            Some(ti) if ti > self.detail_idx => -card_w,
                            Some(_) => card_w,
                            None => 0.0,
                        };
                        self.detail_anim_t0 = self.time;
                    }
                }
            } else {
                self.detail_swipe_on = false;
                self.detail_swipe_dx = 0.0;
            }
        }
        // 过渡动画：0.18s ease-out；到位后再切换 detail_idx 并把偏移归零，画面位置连续无跳变。
        if self.detail_anim {
            let p = ((self.time - self.detail_anim_t0) / 0.18).clamp(0.0, 1.0) as f32;
            let eo = 1.0 - (1.0 - p).powi(3);
            self.detail_swipe_dx = self.detail_anim_from + (self.detail_anim_to - self.detail_anim_from) * eo;
            if p >= 1.0 {
                self.detail_anim = false;
                if let Some(ti) = self.detail_anim_target.take() {
                    if ti < self.detail_list.len() {
                        self.detail_idx = ti;
                    }
                }
                self.detail_swipe_dx = 0.0;
            }
        }
        let cur_path = self.detail_list[self.detail_idx].clone();
        let entry = match self.lib.entry_of(&cur_path).cloned() {
            Some(e) => e,
            None => {
                self.detail_bg = None;
                self.shelf_tap_guard = self.time + 0.38;
                self.view = View::Shelf;
                self.redraw();
                self.draw_shelf(ui, _st);
                return;
            }
        };
        let ox = if self.detail_swipe_on || self.detail_anim {
            self.detail_swipe_dx
        } else {
            0.0
        };

        const TEXT_GRAY: Color = Color::rgb(0x66, 0x66, 0x66);

        ui.push_clip(Rect::new(card.x, card.y, card.w, card.h));
        // 拖动/切换时把相邻页也画出来，让横滑切页像卡片轮播一样平滑过渡（不是瞬间换数据）。
        if ox < -0.5 && self.detail_idx + 1 < n {
            let np = self.detail_list[self.detail_idx + 1].clone();
            if let Some(ne) = self.lib.entry_of(&np).cloned() {
                self.draw_detail_entry(ui, &np, &ne, card, ox + card_w, false);
            }
        } else if ox > 0.5 && self.detail_idx > 0 {
            let pp = self.detail_list[self.detail_idx - 1].clone();
            if let Some(pe) = self.lib.entry_of(&pp).cloned() {
                self.draw_detail_entry(ui, &pp, &pe, card, ox - card_w, false);
            }
        }
        let jumped = self.draw_detail_entry(ui, &cur_path, &entry, card, ox, true);
        ui.pop_clip();
        if jumped {
            return;
        }

        // ---- 底部分页：`1 / N`，14sp #666666，距卡片底约 18dp ----
        ui.text_center(&format!("{} / {}", self.detail_idx + 1, n), card.cx(), card.bottom() - 26.0, 14.0, TEXT_GRAY, false);
    }

    /// 画详情卡片里某一本书的内容（`ox` 为横滑偏移），返回是否点击了位置条跳去导入页。
    fn draw_detail_entry(&mut self, ui: &mut Ui, path: &PathBuf, entry: &Entry, card: Rect, ox: f32, interactive: bool) -> bool {
        const TEXT_MAIN: Color = Color::rgb(0x33, 0x33, 0x33);
        const TEXT_GRAY: Color = Color::rgb(0x66, 0x66, 0x66);
        const TEXT_TAG: Color = Color::rgb(0xAA, 0xAA, 0xAA);
        const LOC_BG: Color = Color::rgb(0xE5, 0xE4, 0xE0);
        let card_w = card.w;
        let left = card.x + 20.0;
        let top = card.y + 20.0;
        let right_in = card.right() - 20.0;

        // ---- 左列：封面 92×125（fitXY）+ 自定义封面（高 25、marginTop 6、12sp #666666）----
        let cov = Rect::new(left + ox, top, 92.0, 125.0);
        ui.fill_rect(cov, COVER_PH);
        if let Some(pic) = self.cover_pic(entry, cov.w, cov.h) {
            ui.draw_pic(&pic, cov, 0.0, 1.0);
        }
        let custom = Rect::new(cov.x, cov.bottom() + 6.0, 92.0, 25.0);
        if interactive {
            let c_resp = ui.hit(wid("detail_cover", 0), custom);
            if c_resp.clicked {
                self.cover_target = Some(entry.path.clone());
                self.toast("请把封面图片拖进窗口");
            }
        }
        ui.text_center("自定义封面", custom.cx(), custom.cy(), 12.0, TEXT_GRAY, false);

        // ---- 右列：书名 18sp #333333 单行省略；三行 14sp 信息 ----
        let rx = cov.right() + 15.0;
        let right_edge = right_in + ox;
        let name = ui.fit_text(&book_title(entry), (right_edge - rx).max(40.0), 18.0, false);
        ui.text_left(&name, rx, top + 15.0, 18.0, TEXT_MAIN, false);

        // 信息块：行高 25、行间 5（作者 / 大小 / 格式），占满右列（去掉旧「查看简介>」后不再留竖线）
        let info_top = top + 30.0 + 10.0;
        let info_w = (right_edge - rx).max(50.0);
        // 作者 / 书名 / 文件大小缓存起来（fs::metadata 只在第一次打开这本书详情时取一次），再次弹出不再等磁盘
        let meta = match self.detail_meta.get(path).cloned() {
            Some(m) => m,
            None => {
                let title = book_title(entry);
                let creator = if entry.creator.trim().is_empty() { "未知作者".to_string() } else { entry.creator.trim().to_string() };
                let fsize = std::fs::metadata(&entry.path).map(|m| m.len()).unwrap_or(0);
                let m = (title, creator, fsize);
                if self.detail_meta.len() >= 256 {
                    self.detail_meta.clear();
                }
                self.detail_meta.insert(path.clone(), m.clone());
                m
            }
        };
        let rows: [(&str, String); 3] = [
            ("作者 : ", meta.1.clone()),
            ("大小 : ", human_size(meta.2)),
            ("格式 : ", "EPUB".to_string()),
        ];
        for (i, (tag, val)) in rows.iter().enumerate() {
            let cy = info_top + 12.5 + i as f32 * 30.0;
            let tag_w = ui.text_left(tag, rx, cy, 14.0, TEXT_TAG, false);
            let vmax = (info_w - tag_w).max(20.0);
            let shown = ui.fit_text(val, vmax, 14.0, false);
            ui.text_left(&shown, rx + tag_w, cy, 14.0, TEXT_GRAY, false);
        }

        // ---- 位置条：#E5E4E0 圆角 5dp、高 35dp、marginTop 10、14sp #AAAAAA、中间省略 ----
        let loc = Rect::new(left + ox, top + 156.0 + 10.0, card_w - 40.0, 35.0);
        ui.fill_round_rect(loc, 5.0, LOC_BG);
        let mut jumped = false;
        if interactive {
            // 位置条可点：跳到导入列表里对应书籍位置，并用蓝框标出（参考阅读器样式）
            let loc_resp = ui.hit(wid("detail_loc", 0), loc);
            if loc_resp.down {
                ui.fill_round_rect(loc, 5.0, Color::rgb(0xDA, 0xD9, 0xD4));
            }
            if loc_resp.clicked {
                if self.import.is_none() {
                    self.import = Some(crate::importer::ImportUi::new());
                }
                if let Some(imp) = self.import.as_mut() {
                    imp.locate(&entry.path);
                }
                self.view = View::Import;
                self.view_scroll = 0.0;
                self.detail_swipe_on = false;
                self.detail_swipe_dx = 0.0;
                self.detail_anim = false;
                self.detail_anim_target = None;
                self.redraw();
                jumped = true;
            }
        }
        let full = format!("位置：{}", entry.path.to_string_lossy());
        let shown = middle_ellipsis(ui, &full, loc.w - 20.0, 14.0);
        ui.text_left(&shown, loc.x + 10.0, loc.cy(), 14.0, TEXT_TAG, false);
        jumped
    }

    // ---------------- 移除确认（整屏） ----------------

    pub fn draw_delete(&mut self, ui: &mut Ui, st: &Style, path: &PathBuf) {
        self.screen_bg(ui, st);
        self.top_bar(ui, "从书架移除", st.panel, st.text, &[]);
        let w = ui.w;
        let h = ui.h;
        if self.shelf_sel.is_empty() {
            self.shelf_sel.insert(path.clone());
        }
        let paths: Vec<PathBuf> = self.shelf_sel.iter().cloned().collect();
        let names: Vec<String> = paths
            .iter()
            .filter_map(|p| self.lib.entry_of(p).map(book_title))
            .collect();
        // 顶部说明卡
        let mut y = TOP_H + 16.0;
        let head = if paths.len() == 1 { "确定把这本书从书架移除吗？".to_string() } else { format!("确定把选中的 {} 本书从书架移除吗？", paths.len()) };
        ui.text_left(&head, 20.0, y + 16.0, 17.0, st.text, true);
        y += 40.0;
        ui.text_left("移除只会从书架列表里去掉，不会动文件本身（除非勾选下面的选项）。", 20.0, y + 10.0, 13.0, st.dim, false);
        y += 34.0;
        // 书名列表
        let list_h = (names.len().min(8) as f32 * 40.0 + 16.0).min(h - y - 180.0).max(48.0);
        let card = Rect::new(16.0, y, w - 32.0, list_h);
        ui.fill_round_rect(card, 10.0, Color::white());
        ui.push_clip(card);
        for (i, name) in names.iter().take(8).enumerate() {
            let lr = Rect::new(card.x + 14.0, card.y + 8.0 + i as f32 * 40.0, card.w - 28.0, 40.0);
            let shown = ui.fit_text(name, lr.w - 8.0, 14.0, false);
            ui.text_left(&shown, lr.x, lr.cy(), 14.0, st.text, false);
        }
        if names.len() > 8 {
            ui.text_left(&format!("… 等 {} 本", names.len()), card.x + 14.0, card.bottom() - 18.0, 12.0, st.dim, false);
        }
        ui.pop_clip();
        y = card.bottom() + 18.0;

        // 删除源文件开关
        let tr = Rect::new(16.0, y, w - 32.0, 48.0);
        ui.fill_round_rect(tr, 10.0, Color::white());
        ui.text_left("同时删除源文件（不可恢复）", tr.x + 14.0, tr.cy(), 14.0, st.text, false);
        let tog = ui.toggle(wid("del_file", 0), Rect::new(tr.right() - 64.0, tr.y, 56.0, tr.h), self.del_file, st.danger);
        self.del_file = tog;
        y += 48.0 + 20.0;

        // 按钮
        let bw = ((w - 44.0) * 0.5).max(120.0);
        let r1 = Rect::new(16.0, y, bw, 46.0);
        let r2 = Rect::new(w - 16.0 - bw, y, bw, 46.0);
        if ui.button(wid("del_cancel", 0), r1, "取消", Color::white(), st.text, 15.0, 10.0) {
            // 回到进入删除前的视图（主书架 / 文件夹页），并解除选择模式。
            self.view = self.del_return_view.take().unwrap_or(View::Shelf);
            self.shelf_edit = false;
            self.folder_edit = false;
            self.shelf_sel.clear();
                        self.folder_frame = None;
            self.redraw();
        }
        if ui.button(wid("del_ok", 0), r2, "移除", st.danger, Color::white(), 15.0, 10.0) {
            let mut n = 0usize;
            let mut last_err: Option<String> = None;
            for p in &paths {
                if let Some(e) = self.lib.remove(p, self.del_file) {
                    last_err = Some(e);
                }
                self.covers.retain(|k| !k.starts_with(&format!("{}@", p.to_string_lossy())));
                n += 1;
            }
            if let Some(e) = last_err {
                self.error = Some(e);
            } else {
                self.toast(format!("已移除 {n} 本"));
            }
            // 删除后留在原文件夹页（若文件夹因剩 1 本自动解散，draw_folder_page 会回主书架）；
            // 并解除选择模式，避免残留选中标识。
            self.view = self.del_return_view.take().unwrap_or(View::Shelf);
            self.shelf_edit = false;
            self.folder_edit = false;
            self.shelf_sel.clear();
                        self.folder_frame = None;
            if self.view == View::Shelf {
                self.shelf_scroll = 0.0;
                self.shelf_scroll_target = 0.0;
            } else {
                self.folder_scroll = 0.0;
                self.folder_over = 0.0;
                self.folder_over_anim = false;
            }
            self.redraw();
        }
    }
}
/// 单行中间省略（`ellipsize=middle`）：超出宽度时保留首尾、中间换成 `…`。
fn middle_ellipsis(ui: &Ui, s: &str, max_w: f32, px: f32) -> String {
    if ui.text_w(s, px, false) <= max_w || max_w <= 0.0 {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut keep = chars.len().saturating_sub(1);
    loop {
        let head = (keep * 2) / 3;
        let tail = keep - head;
        let mut out = String::new();
        for c in &chars[..head.min(chars.len())] {
            out.push(*c);
        }
        out.push('…');
        if tail > 0 {
            for c in &chars[chars.len() - tail..] {
                out.push(*c);
            }
        }
        if ui.text_w(&out, px, false) <= max_w || keep <= 1 {
            return out;
        }
        keep -= 1;
    }
}

/// 书架顶层一格：文件夹（`folders` 下标）或未收纳的书（`entries` 下标）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShelfItem {
    Folder(usize),
    Book(usize),
}

/// 拖拽松手的落点意图（`hi` 为落点所在的顶层格子下标，用于高亮与提示）。
#[derive(Clone, Debug)]
enum DropIntent {
    None,
    /// 书 → 文件夹：放进这个文件夹（`fi` 为 folders 下标）
    IntoFolder { hi: usize, fi: usize },
    /// 书 → 另一本书封面中央：合并成新文件夹（携带目标书路径）
    Merge { hi: usize, target: PathBuf },
    /// 书 → 另一本书（非中央）：调整顶层顺序（`ti` 为 entries 下标）
    ReorderBook { hi: usize, ti: usize },
    /// 书 → 文件夹格：与文件夹换位、占据落点槽位（不被放进文件夹）
    ReorderBookToFolder { hi: usize },
    /// 文件夹 → 其它顶层条目：调整顶层顺序（`hi` 为落点格子下标）
    ReorderFolder { hi: usize },
}

impl DropIntent {
    fn target_idx(&self) -> Option<usize> {
        match self {
            DropIntent::None => None,
            DropIntent::IntoFolder { hi, .. }
            | DropIntent::Merge { hi, .. }
            | DropIntent::ReorderBook { hi, .. }
            | DropIntent::ReorderBookToFolder { hi }
            | DropIntent::ReorderFolder { hi, .. } => Some(*hi),
        }
    }
}

/// 浅色不显眼的 1dp 细边，包裹实际封面矩形（随封面实际尺寸自适应，不是固定盒子）
fn draw_cover_border(ui: &mut Ui, r: Rect) {
    let col = Color::rgba(60, 64, 72, 18);
    let t = 1.0;
    ui.fill_rect(Rect::new(r.x - 0.5, r.y - 0.5, r.w + 1.0, t), col);
    ui.fill_rect(Rect::new(r.x - 0.5, r.bottom() - 0.5, r.w + 1.0, t), col);
    ui.fill_rect(Rect::new(r.x - 0.5, r.y, t, r.h), col);
    ui.fill_rect(Rect::new(r.right() - 0.5, r.y, t, r.h), col);
}

/// 橡皮筋阻尼：拖动越界位移 raw 映射为逐渐饱和的显示位移（上限 cap）。
fn rubber(raw: f32, cap: f32) -> f32 {
    if raw <= 0.0 { 0.0 } else { cap * raw / (raw + cap) }
}
