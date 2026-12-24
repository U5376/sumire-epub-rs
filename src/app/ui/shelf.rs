//! 书架：iReader 7.4 式顶栏（纯图标）+ 直角封面网格（默认 3 列、2dp 间距、183:260 封面、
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
/// 文件夹页顶部暗色区高度：文件夹名贴在内容区上方（iReader 样式位置），点暗色区其它地方返回书架。
pub(crate) const FOLDER_HEADER_H: f32 = 88.0;
/// 封面在格子里的留白：左右各 10dp、上 12dp、下 10dp。
const COVER_SIDE: f32 = 10.0;
const COVER_TOP: f32 = 12.0;
const COVER_BOTTOM: f32 = 10.0;
/// iReader 封面标准比例 183:260。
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
        let key = format!("{}@{}x{}", e.path.to_string_lossy(), tw, th);
        if let Some((_, pic)) = self.covers.get(&key) {
            return pic.clone();
        }
        let file = crate::library::cover_file(&e.path);
        if !file.exists() {
            crate::library::ensure_cover(&e.path);
        }
        let pic = std::fs::read(&file)
            .ok()
            .and_then(|bytes| crate::ui::Pic::decode_cover(&bytes, tw, th))
            .map(Arc::new);
        // 只淘汰最早缓存的少数几张，绝不整表清空（整表清空会让每帧把所有封面重新解码，多选时很卡）
        if self.covers.len() >= 160 {
            let old: Vec<String> = self.covers.keys().take(8).cloned().collect();
            for k in old {
                self.covers.remove(&k);
            }
        }
        self.covers.insert(key.clone(), (tw, pic.clone()));
        pic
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
                let nx = ptr.x - d.off_x;
                let ny = ptr.y - d.off_y;
                // 手指在真实屏幕上会有轻微抖动：位移超过 12dp 才算开始拖动，避免长按后一松手
                // 因为抖了 3~4px 就被当成拖拽、结果编辑顶栏不弹出。
                if (nx - d.x).abs() + (ny - d.y).abs() > 12.0 {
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
                    drag_intent = self.shelf_drop_intent(&items, &g, sy, ptr.x, ptr.y, &d);
                }
                if inh.down && !inh.released {
                    self.shelf_drag = Some(d);
                } else {
                    let on_source = Rect::new(d.x, d.y, d.w, d.h).contains(crate::ui::pos(ptr.x, ptr.y));
                    if !d.moved || (matches!(drag_intent, DropIntent::None) && on_source) {
                        // 原地长按松手（或只是轻微抖动后仍落在原格）：进入编辑态并选中这一项；
                        // 书 → 选中书，文件夹 → 选中文件夹（同样弹出顶部操作栏）。
                        self.shelf_edit = true;
                        self.shelf_edit_at = now;
                        self.shelf_sel.clear();
                        self.shelf_folder_sel = None;
                        if let Some(fname) = &d.folder {
                            self.shelf_folder_sel = Some(fname.clone());
                        } else if !d.path.as_os_str().is_empty() {
                            self.shelf_sel.insert(d.path.clone());
                        }
                    } else {
                        self.shelf_drop(&d, drag_intent.clone());
                    }
                    self.shelf_lp_done = true;
                    self.redraw();
                }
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
                    let merge_hi = hi && matches!(drag_intent, DropIntent::Merge { .. });
                    match items[i] {
                        ShelfItem::Book(ei) => {
                            let e = self.lib.entries[ei].clone();
                            let is_src = self
                                .shelf_drag
                                .as_ref()
                                .is_some_and(|d| d.folder.is_none() && d.path == e.path);
                            if !is_src {
                                self.draw_shelf_cell(ui, &e, dcell, &g, hi, merge_hi);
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
                            if !is_src {
                                let fsel = self.shelf_folder_sel.as_deref() == Some(f.name.as_str());
                                self.draw_folder_cell(ui, &f.name, dcell, &g, hi, fsel);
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
            // 拖拽浮层（原尺寸跟手、不缩放）：先阴影再按书格 / 文件夹样式绘制
            if let Some(d) = self.shelf_drag.clone() {
                let cell = Rect::new(d.x, d.y, d.w, d.h);
                ui.fill_round_rect(Rect::new(cell.x + 2.0, cell.y + 4.0, cell.w, cell.h), 2.0, Color::rgba(0, 0, 0, 36));
                if let Some(fname) = &d.folder {
                    // 长按拿起文件夹时浮层沿用选中样式：菜单与选中态在按满 300ms 当帧就可见，不用等松手
                    let fsel = self.shelf_folder_sel.as_deref() == Some(fname.as_str());
                    self.draw_folder_cell(ui, fname, cell, &g, false, fsel);
                } else if let Some(e) = self.lib.entry_of(&d.path).cloned() {
                    self.draw_shelf_cell(ui, &e, cell, &g, false, false);
                }
                // 落点提示：合并 / 放入文件夹 / 调整顺序
                let hint = match &drag_intent {
                    DropIntent::None => String::new(),
                    DropIntent::IntoFolder { .. } => "松手移入文件夹".to_string(),
                    DropIntent::Merge { .. } => "松手合并为文件夹".to_string(),
                    DropIntent::ReorderBook { .. } | DropIntent::ReorderBookToFolder { .. } | DropIntent::ReorderFolder { .. } => "松手调整顺序".to_string(),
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
                                    self.shelf_folder_sel = None;
                                    if self.shelf_sel.contains(&p) {
                                        self.shelf_sel.remove(&p);
                                        if self.shelf_sel.is_empty() {
                                            self.shelf_edit = false;
                                        }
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
                            if self.shelf_edit {
                                if now - self.shelf_edit_at > 0.25 {
                                    let on = self.shelf_folder_sel.as_deref() == Some(f.name.as_str());
                                    self.shelf_sel.clear();
                                    if on {
                                        self.shelf_folder_sel = None;
                                        self.shelf_edit = false;
                                    } else {
                                        self.shelf_folder_sel = Some(f.name.clone());
                                    }
                                }
                            } else {
                                self.view = View::Folder(f.name.clone());
                                self.folder_scroll = 0.0;
                                self.folder_over = 0.0;
                                self.folder_over_anim = false;
                                self.folder_edit = false;
                                self.folder_rename = None;
                                self.folder_rename_focus = false;
                                self.shelf_edit = false;
                                self.shelf_sel.clear();
                                self.shelf_folder_sel = None;
                                self.folder_edit_at = now;
                                self.drag_slots.clear();
                                self.redraw();
                            }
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
                self.shelf_folder_sel = None;
            }
            let mut right = w - 4.0;
            for (i, ic) in [Icon::Trash, Icon::Folder, Icon::Info].iter().enumerate() {
                let br = Rect::new(right - 48.0, 4.0, 48.0, 48.0);
                if ui.icon_button(wid("shelf_edit_act", i as i64), br, *ic, Color::white(), 24.0) {
                    match i {
                        0 => {
                            if let Some(fname) = self.shelf_folder_sel.clone() {
                                // 选中的是文件夹：解散分组（书放回书架，不删文件）
                                if let Some(cnt) = self.lib.dissolve_folder(&fname) {
                                    self.toast(format!("已解散文件夹「{fname}」，{cnt} 本书已放回书架"));
                                }
                                self.shelf_folder_sel = None;
                                self.shelf_edit = false;
                            } else {
                                self.begin_delete();
                            }
                        }
                        1 => {
                            if self.shelf_folder_sel.is_some() {
                                self.toast("文件夹不能移动到其它位置");
                            } else if self.shelf_sel.is_empty() {
                                self.toast("请先选择要移动的书");
                            } else {
                                self.move_back_folder = None;
                                self.view = View::MoveTo;
                                self.view_scroll = 0.0;
                                self.redraw();
                            }
                        }
                        _ => {
                            if let Some(fname) = self.shelf_folder_sel.clone() {
                                let cnt = self.lib.folders.iter().find(|f| f.name == fname).map(|f| f.paths.len()).unwrap_or(0);
                                self.toast(format!("文件夹「{fname}」共 {cnt} 本书"));
                            } else if !self.shelf_sel.is_empty() {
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
            let fsel = self.shelf_folder_sel.clone();
            let all = n_sel == self.lib.entries.len() && !self.lib.entries.is_empty();
            let sel_r = Rect::new(8.0, nav.y, 96.0, NAV_H);
            let col = Color::rgb(0x65, 0xA7, 0xFF);
            if ui.text_button(wid("shelf_selall", 0), sel_r, if all { "取消全选" } else { "全选" }, col, Color::rgba(0, 0, 0, 12), 16.0, false) {
                self.shelf_folder_sel = None;
                if all {
                    self.shelf_sel.clear();
                } else {
                    self.shelf_sel = self.lib.entries.iter().map(|e| e.path.clone()).collect();
                }
            }
            let center_txt = if fsel.is_some() { "已选 1 个文件夹".to_string() } else { format!("已选 {n_sel} 本") };
            ui.text_center(&center_txt, w * 0.5, nav.cy(), 15.0, Color::rgb(0x33, 0x33, 0x33), false);
            let del_r = Rect::new(w - 8.0 - 96.0, nav.y, 96.0, NAV_H);
            let can_del = n_sel > 0 || fsel.is_some();
            if ui.text_button(wid("edit_del", 0), del_r, "删除", if can_del { Color::rgb(0xE8, 0x55, 0x4D) } else { NAV_OFF }, Color::rgba(0, 0, 0, 12), 16.0, false) && can_del {
                if let Some(fname) = fsel {
                    if let Some(cnt) = self.lib.dissolve_folder(&fname) {
                        self.toast(format!("已解散文件夹「{fname}」，{cnt} 本书已放回书架"));
                    }
                    self.shelf_folder_sel = None;
                    self.shelf_edit = false;
                } else {
                    self.begin_delete();
                }
            }
        } else {
            let half = w * 0.5;
            let items = [(Icon::Home, "书架"), (Icon::User, "我的")];
            for (i, (ic, label)) in items.iter().enumerate() {
                let cr = Rect::new(i as f32 * half, nav.y, half, NAV_H);
                let resp = ui.hit(wid("shelf_nav", i as i64), cr);
                let col = if i == self.shelf_tab as usize { ACCENT } else { NAV_OFF };
                ui.icon(*ic, cr.cx(), nav.y + 18.0, 30.0, col, 1.8);
                ui.text_center(label, cr.cx(), nav.y + 44.0, 10.0, col, i == self.shelf_tab as usize);
                if resp.clicked && i == 1 {
                    self.shelf_tab = 1;
                    self.my_scroll = 0.0;
                }
            }
        }
        let _ = st;
    }

    /// 一格书：封面（等比 contain 完整显示、不裁剪，沿实际封面画一条浅色细边）+ 编辑徽标。
    /// `hi`：拖拽悬停目标高亮；`merge_hi`：悬停在书封中央（松手会合并成文件夹），描边更实。
    /// 不再有任何按下 / 长按缩放动画（封面恒为 1.0）。
    fn draw_shelf_cell(&mut self, ui: &mut Ui, e: &Entry, cell: Rect, g: &ShelfGrid, hi: bool, merge_hi: bool) {
        let cov = Rect::new(cell.x + COVER_SIDE, cell.y + COVER_TOP, g.cover_w, g.cover_h);
        let pic = self.cover_pic(e, cov.w, cov.h);
        // 封面背后不再画阴影 / 底块：封面最终显示区域（contain，居中）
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
                // 无封面占位：底色 + 书名两行
                ui.fill_rect(cov, COVER_PH);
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
        draw_cover_border(ui, shown);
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
        if self.shelf_edit || self.folder_edit {
            let on = self.shelf_sel.contains(&e.path);
            let (cx, cy) = (shown.right() - 4.0 - 10.0, shown.y + 4.0 + 10.0);
            if on {
                ui.fill_circle(cx, cy, 10.0, ACCENT);
                ui.icon(Icon::Check, cx, cy, 13.0, Color::white(), 2.2);
            } else {
                ui.fill_circle(cx, cy, 10.0, Color::rgba(0, 0, 0, 90));
                ui.stroke_circle(cx, cy, 6.5, 1.5, Color::white());
            }
        }
    }

    /// 文件夹格（iReader 7.4 `BookImageFolderView` 样式）：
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
        let entries = self.lib.folder_entries_sorted(name);
        let cnt = entries.len();
        if cnt <= 1 {
            // 只有 1 本（或空的瞬间）：整块一张封面 / 占位（不描边框）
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
        // 底部蓝色标签条（iReader：直角、浅蓝 #98B5E2、白字，随格子高度等比变化）
        let bar = Rect::new(x, y + h - bar_h, w, bar_h);
        ui.fill_rect(bar, Color::rgb(0x98, 0xB5, 0xE2));
        let label = ui.fit_text(name, bar.w - 6.0, label_px, false);
        ui.text_center(&label, bar.cx(), bar.cy(), label_px, Color::white(), false);
        if hi {
            ui.stroke_round_rect(Rect::new(x, y, w, h).inset(-2.0), 3.0, 2.0, Color::rgba(0x65, 0xA7, 0xFF, 235));
        }
        // 编辑态右上 20dp 圆形选择徽标（主书架编辑态）
        if self.shelf_edit {
            let (cx, cy) = (x + w - 14.0, y + 14.0);
            if sel {
                ui.fill_circle(cx, cy, 10.0, ACCENT);
                ui.icon(Icon::Check, cx, cy, 13.0, Color::white(), 2.2);
            } else {
                ui.fill_circle(cx, cy, 10.0, Color::rgba(0, 0, 0, 90));
                ui.stroke_circle(cx, cy, 6.5, 1.5, Color::white());
            }
        }
    }

    /// 当前书架顶层条目：文件夹在前（按 folders 顺序），未收纳进文件夹的书在后（按 entries 顺序）。
    fn shelf_items(&self) -> Vec<ShelfItem> {
        self.lib
            .top_items()
            .into_iter()
            .map(|(is_folder, idx)| if is_folder { ShelfItem::Folder(idx) } else { ShelfItem::Book(idx) })
            .collect()
    }

    /// 指针 `(px, py)` 落在哪个格子、松手会做什么。
    /// — 书拖到文件夹上：`IntoFolder`；书拖到另一本书封面中央：`Merge`（合并成新文件夹）；
    ///   拖到另一本书的非中央位置：`ReorderBook`（调整顺序）；文件夹拖到文件夹：`ReorderFolder`。
    fn shelf_drop_intent(
        &self,
        items: &[ShelfItem],
        g: &ShelfGrid,
        sy: f32,
        px: f32,
        py: f32,
        d: &ShelfDrag,
    ) -> DropIntent {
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
        let Some(hi) = hit else { return DropIntent::None };
        if let Some(fname) = &d.folder {
            // 拖的是文件夹：可以和任何其它顶层条目（文件夹或书）换位
            let same = matches!(items.get(hi), Some(ShelfItem::Folder(fi)) if self.lib.folders.get(*fi).is_some_and(|f| &f.name == fname));
            if !same {
                return DropIntent::ReorderFolder { hi };
            }
            return DropIntent::None;
        }
        match items.get(hi).copied() {
            Some(ShelfItem::Folder(fi)) => {
                if self.lib.folders.get(fi).is_none() {
                    return DropIntent::None;
                }
                // 书拖到文件夹格上分区：
                // · 封面中央 50% 区域 → 移入该文件夹（IntoFolder）
                // · 封面边缘 / 底部名条 / 格子空白 → 与文件夹换位（书占该格、文件夹被挤到原槽位）
                let row = hi / g.cols;
                let col = hi % g.cols;
                let cell = Rect::new(
                    GRID_PAD + col as f32 * (g.cell_w + GRID_GAP),
                    sy + row as f32 * (g.cell_h + GRID_GAP),
                    g.cell_w,
                    g.cell_h,
                );
                let cov = Rect::new(cell.x + COVER_SIDE, cell.y + COVER_TOP, g.cover_w, g.cover_h);
                let core = Rect::new(cov.x + cov.w * 0.25, cov.y + cov.h * 0.25, cov.w * 0.50, cov.h * 0.50);
                if core.contains(crate::ui::pos(px, py)) {
                    DropIntent::IntoFolder { hi, fi }
                } else {
                    DropIntent::ReorderBookToFolder { hi }
                }
            }
            Some(ShelfItem::Book(ti)) => {
                let Some(tp) = self.lib.entries.get(ti).map(|e| e.path.clone()) else { return DropIntent::None };
                if tp == d.path {
                    return DropIntent::None;
                }
                let row = hi / g.cols;
                let col = hi % g.cols;
                let cell = Rect::new(
                    GRID_PAD + col as f32 * (g.cell_w + GRID_GAP),
                    sy + row as f32 * (g.cell_h + GRID_GAP),
                    g.cell_w,
                    g.cell_h,
                );
                let cov = Rect::new(cell.x + COVER_SIDE, cell.y + COVER_TOP, g.cover_w, g.cover_h);
                let core = Rect::new(cov.x + cov.w * 0.30, cov.y + cov.h * 0.30, cov.w * 0.40, cov.h * 0.40);
                if core.contains(crate::ui::pos(px, py)) {
                    DropIntent::Merge { hi, target: tp }
                } else if self.lib.entries.iter().any(|e| e.path == d.path) {
                    DropIntent::ReorderBook { hi, ti }
                } else {
                    DropIntent::None
                }
            }
            None => DropIntent::None,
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
                    self.shelf_folder_sel = None;
                    return true;
                }
            }
            DropIntent::Merge { target, .. } => {
                if let Some(name) = self.lib.merge_into_new_folder(&d.path, &target) {
                    self.toast(format!("已合并为「{name}」"));
                    self.shelf_edit = false;
                    self.shelf_sel.clear();
                    self.shelf_folder_sel = None;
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
            self.del_file = false;
            self.view = View::Delete(p);
        }
    }

    pub fn draw_my(&mut self, ui: &mut Ui, st: &Style) {
        let w = ui.w;
        let h = ui.h;
        ui.fill(Color::rgb(0xF5, 0xF6, 0xF8));
        // 顶栏「我的」
        ui.fill_rect(Rect::new(0.0, 0.0, w, TOP_H), SHELF_BLUE);
        ui.text_left("我的", 16.0, TOP_H * 0.5, 20.0, Color::white(), true);

        let body = Rect::new(0.0, TOP_H, w, (h - TOP_H - NAV_H).max(1.0));
        use crate::settings::{SHELF_COLS_MAX, SHELF_COLS_MIN};
        let cols_now = self.settings.shelf_cols.clamp(SHELF_COLS_MIN, SHELF_COLS_MAX);
        let rows: Vec<(&str, String, u8)> = vec![
            ("导入本地书籍", "扫描手机里的 EPUB，或按目录勾选导入".to_string(), 0),
            ("阅读设置", "主题 · 字体 · 排版 · 翻页".to_string(), 1),
            (
                "书架列数",
                format!("当前 {cols_now} 列（{SHELF_COLS_MIN}–{SHELF_COLS_MAX} 列）"),
                6,
            ),
            ("数据备份", format!("备份目录：{}", crate::settings::backup_root().display()), 2),
            ("字体目录", format!("把 .ttf/.otf 放进：{}", crate::settings::fonts_dirs().first().map(|p| p.display().to_string()).unwrap_or_default()), 3),
            (
                "存储权限",
                if crate::platform::perm::has_storage_permission() {
                    "已授权（可扫描 / 导入外部目录）".to_string()
                } else {
                    "未授权，点此去系统设置授权".to_string()
                },
                4,
            ),
            ("关于", format!("Sumire EPUB Reader · 书架 {} 本 · iReader 7.4 界面复刻", self.lib.entries.len()), 5),
        ];
        let row_h = 62.0;
        let card_h = rows.len() as f32 * row_h + 8.0;
        let content_h = card_h + 24.0;
        ui.push_clip(body);
        { let mut __sc = self.my_scroll; self.list_scroll(ui, body, content_h, &mut __sc); self.my_scroll = __sc; }
        let mut y = body.y + 12.0 - self.my_scroll;
        let card = Rect::new(12.0, y, w - 24.0, card_h);
        ui.fill_round_rect(card, 12.0, Color::white());
        y += 4.0;
        let labels: Vec<&str> = rows.iter().map(|r| r.0).collect();
        for (i, (title, sub, kind)) in rows.iter().enumerate() {
            let rr = Rect::new(12.0, y + i as f32 * row_h, w - 24.0, row_h);
            let id = wid("my_row", i as i64);
            let resp = ui.hit(id, rr);
            if resp.down && *kind != 6 {
                ui.fill_rect(rr, Color::rgba(0, 0, 0, 14));
            }
            if i > 0 {
                ui.fill_rect(Rect::new(rr.x + 16.0, rr.y, rr.w - 16.0, 0.5), Color::rgb(232, 233, 236));
            }
            ui.text_left(title, rr.x + 16.0, rr.y + 21.0, 16.0, Color::rgb(30, 30, 34), false);
            let sub_w = if *kind == 6 { rr.w - 150.0 } else { rr.w - 56.0 };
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
                    self.settings.save();
                    self.shelf_scroll = 0.0;
                    self.shelf_scroll_target = 0.0;
                } else if rs.clicked && can_inc {
                    self.settings.shelf_cols = cols_now + 1;
                    self.settings.save();
                    self.shelf_scroll = 0.0;
                    self.shelf_scroll_target = 0.0;
                }
            } else {
                ui.icon(Icon::ChevronRight, rr.right() - 20.0, rr.cy(), 16.0, Color::rgb(170, 174, 180), 1.8);
            }
            if resp.clicked && *kind != 6 {
                match *kind {
                    0 => self.open_import(),
                    1 => {
                        self.view = View::Settings;
                        self.settings_sub = 0;
                        self.settings_scroll = 0.0;
                    }
                    2 => {
                        self.backups = Some(crate::settings::backups());
                        self.view = View::Settings;
                        self.settings_sub = 2;
                        self.settings_scroll = 0.0;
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
                        self.toast("Sumire EPUB · CPUI 界面");
                    }
                }
                let _ = &labels;
            }
        }
        ui.pop_clip();

        // 底部导航
        let nav = Rect::new(0.0, h - NAV_H, w, NAV_H);
        ui.fill_rect(nav, Color::white());
        ui.fill_rect(Rect::new(0.0, nav.y, w, 1.0), Color::rgb(0xDD, 0xDD, 0xDD));
        let half = w * 0.5;
        let items = [(Icon::Home, "书架"), (Icon::User, "我的")];
        for (i, (ic, label)) in items.iter().enumerate() {
            let cr = Rect::new(i as f32 * half, nav.y, half, NAV_H);
            let resp = ui.hit(wid("shelf_nav", i as i64), cr);
            let col = if i == 1 { ACCENT } else { NAV_OFF };
            ui.icon(*ic, cr.cx(), nav.y + 18.0, 30.0, col, 1.8);
            ui.text_center(label, cr.cx(), nav.y + 44.0, 10.0, col, i == 1);
            if resp.clicked && i == 0 {
                self.shelf_tab = 0;
            }
        }
        let _ = st;
    }

    // ---------------- 文件夹页（点书架上的文件夹进入） ----------------

    /// 文件夹页（iReader 7.4 样式）：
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
                self.draw_shelf(ui, st);
                return;
            }
        };
        let now = self.time;
        let dt = if ui.input.dt > 0.0 { ui.input.dt } else { 0.016 };
        // 文件夹展开为底部浮层：内容区高约为页面 80%，上方整块（0..top_h）铺 70% 黑色半透明遮罩，
        // 不留透明区域；拖拽中的书与编辑操作栏绘制在遮罩之上。
        let sheet_h = (h * 0.80).round().clamp(200.0, h);
        let sheet_y = h - sheet_h;
        let top_h = sheet_y + FOLDER_HEADER_H;
        // 背景：把静态书架（清空输入调用，不抢手势）拍成一张全屏快照缓存起来，之后每帧只是 1:1 贴图；
        // 改名输入时连快照都复用现成的，不重画整排封面 —— 打字 / 删除每帧都很轻。
        let sw = ui.surface.width();
        let sh = ui.surface.height();
        let renaming = self.folder_rename.is_some();
        let frame_key = format!("{name}|{sw}|{sh}|{}|{}|{}", self.folder_scroll.round() as i32, self.folder_edit as u8, self.folder_over.round() as i32);
        let mut frame_hit = false;
        if renaming {
            if let Some((k, cw, ch, pic)) = &self.folder_frame {
                if *k == frame_key && *cw == sw && *ch == sh {
                    let pic = pic.clone();
                    ui.draw_pic(&pic, Rect::new(0.0, 0.0, w, h), 0.0, 1.0);
                    frame_hit = true;
                }
            }
        }
        if !frame_hit {
            let cache_hit = matches!(&self.folder_bg, Some((nm, cw, ch, _)) if nm == name && *cw == sw && *ch == sh);
            if cache_hit && !renaming {
                let pic = self.folder_bg.as_ref().unwrap().3.clone();
                ui.draw_pic(&pic, Rect::new(0.0, 0.0, w, h), 0.0, 1.0);
            } else if !renaming {
                self.draw_shelf_static(ui, st);
                let pic = Arc::new(crate::ui::Pic { w: sw, h: sh, data: ui.surface.pixels().to_vec() });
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
                    ui.draw_pic(&pic, Rect::new(0.0, 0.0, w, h), 0.0, 1.0);
                    ui.pop_clip();
                }
            }
        }
        ui.fill_rect(Rect::new(0.0, 0.0, w, top_h), Color::rgba(0, 0, 0, 179));
        if self.folder_edit {
            let shown = ui.fit_text(name, w - 120.0, 16.0, false);
            ui.text_center(&shown, w * 0.5, sheet_y + FOLDER_HEADER_H - 26.0, 16.0, Color::white(), true);
        }
        if !self.folder_edit {
            let cy = sheet_y + FOLDER_HEADER_H - 26.0;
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
                let clicked = ui.text_input(wid("folder_rename_in", 0), inp, &mut ed, "文件夹名称", self.folder_rename_focus, &sin, 16.0);
                let ok_r = Rect::new(inp.right() + 6.0, inp.y, 34.0, 36.0);
                let ok = ui.icon_button(wid("folder_rename_ok", 0), ok_r, Icon::Check, Color::white(), 20.0);
                let del_r = Rect::new(inp.right() - 30.0, inp.y + 4.0, 28.0, 28.0);
                let del = ui.hit(wid("folder_name_del", 0), del_r);
                ui.fill_circle(del_r.cx(), del_r.cy(), 9.0, if del.down { Color::rgb(150, 152, 158) } else { Color::rgb(186, 188, 194) });
                ui.icon(Icon::Close, del_r.cx(), del_r.cy(), 12.0, Color::white(), 1.8);
                let mut focus = self.folder_rename_focus;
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
                    self.ime_want = Some(Pos { x: inp.x + 16.0, y: inp.bottom() });
                    ed.handle(&ui.input.keys, &ui.input.text, false);
                    if ed.buf.chars().count() > 10 {
                        let s: String = ed.buf.chars().take(10).collect();
                        ed.set(&s);
                    }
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
                    let mut e = crate::ui::Edit::default();
                    e.set(name);
                    self.folder_rename = Some((name.to_string(), e));
                    self.folder_rename_focus = true;
                    self.ime_want = Some(Pos { x: w * 0.5, y: cy + 22.0 });
                    self.redraw();
                } else if outer.clicked {
                    // 点文件夹外（顶部区域）→ 返回书架，留防误触时间避免连点落到书籍上
                    self.shelf_tap_guard = self.time + 0.38;
                    self.view = View::Shelf;
                    self.folder_scroll = 0.0;
                    self.folder_over = 0.0;
                    self.folder_over_anim = false;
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
        let mut n = entries.len();
        if n == 0 {
            return;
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
            let nx = ptr.x - d.off_x;
            let ny = ptr.y - d.off_y;
            // 同主书架：位移超过 12dp 才算真正拖动，避免长按后手指轻抖被误判而弹不出顶栏
            if (nx - d.x).abs() + (ny - d.y).abs() > 12.0 {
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
            if d.moved {
                for i in 0..n {
                    let col = i % g.cols;
                    let row = i / g.cols;
                    let cell = Rect::new(
                        GRID_PAD + col as f32 * (g.cell_w + GRID_GAP),
                        sy + row as f32 * (g.cell_h + GRID_GAP),
                        g.cell_w,
                        g.cell_h,
                    );
                    if cell.contains(crate::ui::pos(ptr.x, ptr.y)) {
                        if entries[i].path != d.path {
                            drag_to = Some(i);
                        }
                        break;
                    }
                }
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
                    self.shelf_folder_sel = None;
                    self.shelf_sel.insert(d.path.clone());
                } else if drag_out {
                    // 拖到顶部暗色区（文件夹外）松手：把书移出文件夹、放回主书架；
                    // 若文件夹只剩 1 本会自动解散，此时直接退回主书架（剩余那本顶替原文件夹槽位）。
                    if self.lib.remove_from_folder(name, &d.path) {
                        self.shelf_sel.remove(&d.path);
                        self.folder_frame = None;
                        self.folder_bg = None;
                        let still_exists = self.lib.folders.iter().any(|f| f.name == name);
                        if !still_exists {
                            self.toast("文件夹只剩一本，已自动解散并放回主书架");
                            self.shelf_edit = false;
                            self.shelf_sel.clear();
                            self.shelf_folder_sel = None;
                            self.folder_edit = false;
                            self.folder_scroll = 0.0;
                            self.folder_over = 0.0;
                            self.folder_over_anim = false;
                            self.folder_rename = None;
                            self.folder_rename_focus = false;
                            self.shelf_drag = None;
                            self.shelf_press = None;
                            self.drag_slots.clear();
                            self.shelf_lp_done = true;
                            self.shelf_tap_guard = self.time + 0.38;
                            self.view = View::Shelf;
                            self.redraw();
                            self.draw_shelf(ui, st);
                            return;
                        }
                        self.toast("已移出文件夹，放回主书架");
                        entries = self.lib.folder_entries_sorted(name);
                        n = entries.len();
                        if self.shelf_sel.is_empty() {
                            self.folder_edit = false;
                        }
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
                    self.draw_shelf_cell(ui, &entries[i], dcell, &g, drag_to == Some(i), false);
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
                        if self.shelf_sel.is_empty() {
                            self.folder_edit = false;
                        }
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
                self.draw_shelf_cell(ui, &e, cell, &g, false, false);
            }
            if d.moved && (drag_out || drag_to.is_some()) {
                let hint = if drag_out { "松手移出文件夹" } else { "松手调整顺序" };
                let hw = ui.text_w(hint, 13.0, false) + 28.0;
                let hr = Rect::new((w - hw) * 0.5, content.bottom() - 44.0, hw, 32.0);
                ui.fill_round_rect(hr, 16.0, Color::rgba(34, 34, 38, 215));
                ui.text_center(hint, hr.cx(), hr.cy(), 13.0, Color::white(), false);
            }
        }

        // 编辑态顶栏 / 底栏（与主书架编辑态相同布局，操作范围为文件夹内的书）
        if self.folder_edit {
            ui.fill_rect(Rect::new(0.0, 0.0, w, TOP_H), SHELF_BLUE);
            let done = Rect::new(4.0, 4.0, 48.0, 48.0);
            if ui.icon_button(wid("folder_done", 0), done, Icon::Check, Color::white(), 24.0) {
                self.folder_edit = false;
                self.shelf_sel.clear();
            }
            let mut right = w - 4.0;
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
            let n_sel = self.shelf_sel.len();
            let all = n_sel == n && n > 0;
            let sel_r = Rect::new(8.0, nav.y, 96.0, NAV_H);
            let col = Color::rgb(0x65, 0xA7, 0xFF);
            if ui.text_button(wid("folder_selall", 0), sel_r, if all { "取消全选" } else { "全选" }, col, Color::rgba(0, 0, 0, 12), 16.0, false) {
                if all {
                    self.shelf_sel.clear();
                } else {
                    self.shelf_sel = entries.iter().map(|e| e.path.clone()).collect();
                }
            }
            ui.text_center(&format!("已选 {n_sel} 本"), w * 0.5, nav.cy(), 15.0, Color::rgb(0x33, 0x33, 0x33), false);
            let del_r = Rect::new(w - 8.0 - 96.0, nav.y, 96.0, NAV_H);
            let na_off = Color::rgb(0xBB, 0xBE, 0xC4);
            if ui.text_button(wid("folder_del", 0), del_r, "删除", if n_sel > 0 { Color::rgb(0xE8, 0x55, 0x4D) } else { na_off }, Color::rgba(0, 0, 0, 12), 16.0, false) && n_sel > 0 {
                self.begin_delete();
            }
        }
        // 正常显示（非编辑 / 非改名 / 无拖拽 / 无过伸）时，把整帧拍成快照；改名输入时直接贴这张图，
        // 书籍封面不会消失，也不必每敲一个字就重画所有封面。
        if !self.folder_edit && self.folder_rename.is_none() && !renaming && self.shelf_drag.is_none() && self.folder_over.abs() < 0.5 && !self.folder_over_anim {
            let (sw2, sh2) = ui.surface.size();
            let key2 = format!("{name}|{sw2}|{sh2}|{}|0|0", self.folder_scroll.round() as i32);
            let same = matches!(&self.folder_frame, Some((k, cw, ch, _)) if *k == key2 && *cw == sw2 && *ch == sh2);
            if !same {
                let pic = Arc::new(crate::ui::Pic { w: sw2, h: sh2, data: ui.surface.pixels().to_vec() });
                self.folder_frame = Some((key2, sw2, sh2, pic));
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
        self.detail_t0 = self.time;
        self.detail_bg = None;
        self.view = View::Detail(first);
        self.view_scroll = 0.0;
        self.redraw();
    }

    // ---------------- 移动到（书 / 文件夹 / 新建文件夹） ----------------

    /// iReader「移动到」：把编辑态选中的书放回主书架、放进某个已有文件夹，或全部归入一个新建文件夹。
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
            self.shelf_folder_sel = None;
            self.folder_frame = None;
            self.folder_bg = None;
            self.move_back_folder = None;
            self.view = View::Shelf;
            self.view_scroll = 0.0;
            self.redraw();
        }
    }

    // ---------------- 书籍详情（iReader BookDetailFrameLayout 浮窗） ----------------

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
        let cur_path = self.detail_list[self.detail_idx].clone();
        let n = self.detail_list.len();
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

        // 卡片内横滑切页（多本时）：与设置面板同样的「累计位移、松手过 40dp 切页」
        let swipe = ui.hit(wid("detail_swipe", 0), card);
        if n > 1 {
            if swipe.down && !self.detail_swipe_on {
                self.detail_swipe_on = true;
                self.detail_swipe_dx = 0.0;
            }
            if self.detail_swipe_on {
                if swipe.dragging {
                    self.detail_swipe_dx += swipe.drag_dx;
                }
                if !ui.input.down {
                    let dx = self.detail_swipe_dx;
                    self.detail_swipe_on = false;
                    self.detail_swipe_dx = 0.0;
                    if dx <= -40.0 && self.detail_idx + 1 < self.detail_list.len() {
                        self.detail_idx += 1;
                    } else if dx >= 40.0 && self.detail_idx > 0 {
                        self.detail_idx -= 1;
                    }
                }
            }
        } else {
            self.detail_swipe_on = false;
            self.detail_swipe_dx = 0.0;
        }
        let entry = if self.detail_list[self.detail_idx] == cur_path {
            entry
        } else {
            match self.lib.entry_of(&self.detail_list[self.detail_idx]).cloned() {
                Some(e) => e,
                None => return,
            }
        };
        let ox = if self.detail_swipe_on { self.detail_swipe_dx.clamp(-w * 0.4, w * 0.4) } else { 0.0 };

        const TEXT_MAIN: Color = Color::rgb(0x33, 0x33, 0x33);
        const TEXT_GRAY: Color = Color::rgb(0x66, 0x66, 0x66);
        const TEXT_TAG: Color = Color::rgb(0xAA, 0xAA, 0xAA);
        const LOC_BG: Color = Color::rgb(0xE5, 0xE4, 0xE0);

        let left = card.x + 20.0;
        let top = card.y + 20.0;
        let right_in = card.right() - 20.0;

        ui.push_clip(Rect::new(card.x, card.y, card.w, card.h));

        // ---- 左列：封面 92×125（fitXY）+ 自定义封面（高 25、marginTop 6、12sp #666666）----
        let cov = Rect::new(left + ox, top, 92.0, 125.0);
        ui.fill_rect(cov, COVER_PH);
        if let Some(pic) = self.cover_pic(&entry, cov.w, cov.h) {
            ui.draw_pic(&pic, cov, 0.0, 1.0);
        }
        let custom = Rect::new(cov.x, cov.bottom() + 6.0, 92.0, 25.0);
        let c_resp = ui.hit(wid("detail_cover", 0), custom);
        ui.text_center("自定义封面", custom.cx(), custom.cy(), 12.0, TEXT_GRAY, false);
        if c_resp.clicked {
            self.cover_target = Some(entry.path.clone());
            self.toast("请把封面图片拖进窗口");
        }

        // ---- 右列：书名 18sp #333333 单行省略；三行 14sp 信息 ----
        let rx = cov.right() + 15.0;
        let right_edge = right_in + ox;
        let name = ui.fit_text(&book_title(&entry), (right_edge - rx).max(40.0), 18.0, false);
        ui.text_left(&name, rx, top + 15.0, 18.0, TEXT_MAIN, false);

        // 信息块：行高 25、行间 5（作者 / 大小 / 格式），占满右列（去掉旧「查看简介>」后不再留竖线）
        let info_top = top + 30.0 + 10.0;
        let info_w = (right_edge - rx).max(50.0);
        // 作者 / 书名 / 文件大小缓存起来（fs::metadata 只在第一次打开这本书详情时取一次），再次弹出不再等磁盘
        let meta = match self.detail_meta.get(&cur_path).cloned() {
            Some(m) => m,
            None => {
                let title = book_title(&entry);
                let creator = if entry.creator.trim().is_empty() { "未知作者".to_string() } else { entry.creator.trim().to_string() };
                let fsize = std::fs::metadata(&entry.path).map(|m| m.len()).unwrap_or(0);
                let m = (title, creator, fsize);
                if self.detail_meta.len() >= 256 {
                    self.detail_meta.clear();
                }
                self.detail_meta.insert(cur_path.clone(), m.clone());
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
        // 位置条可点：跳到导入列表里对应书籍位置，并用蓝框标出（iReader 7.4 样式）
        let loc_resp = ui.hit(wid("detail_loc", 0), loc);
        if loc_resp.down {
            ui.fill_round_rect(loc, 5.0, Color::rgb(0xDA, 0xD9, 0xD4));
        }
        let full = format!("位置：{}", entry.path.to_string_lossy());
        let shown = middle_ellipsis(ui, &full, loc.w - 20.0, 14.0);
        ui.text_left(&shown, loc.x + 10.0, loc.cy(), 14.0, TEXT_TAG, false);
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
            self.redraw();
            return;
        }

        ui.pop_clip();

        // ---- 底部分页：`1 / N`，14sp #666666，距卡片底约 18dp ----
        ui.text_center(&format!("{} / {}", self.detail_idx + 1, n), card.cx(), card.bottom() - 26.0, 14.0, TEXT_GRAY, false);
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
            self.view = View::Shelf;
            if !self.shelf_edit {
                self.shelf_sel.clear();
            }
        }
        if ui.button(wid("del_ok", 0), r2, "移除", st.danger, Color::white(), 15.0, 10.0) {
            let mut n = 0usize;
            let mut last_err: Option<String> = None;
            for p in &paths {
                if let Some(e) = self.lib.remove(p, self.del_file) {
                    last_err = Some(e);
                }
                self.covers.retain(|k, _| !k.starts_with(&format!("{}@", p.to_string_lossy())));
                n += 1;
            }
            if let Some(e) = last_err {
                self.error = Some(e);
            } else {
                self.toast(format!("已移除 {n} 本"));
            }
            self.shelf_edit = false;
            self.shelf_sel.clear();
            self.shelf_scroll = 0.0;
                    self.shelf_scroll_target = 0.0;
            self.view = View::Shelf;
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
