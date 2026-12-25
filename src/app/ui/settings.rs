//! 完整设置页（书架「我的 → 阅读设置」与阅读页底栏「更多」共用）。
//! 子页：0 主设置 / 1 正文字体 / 2 数据备份 / 3 排版方案。
//! 所有数值项都是「− 数字 +」步进器，无任何弹窗。

use super::{wid, ACCENT, TOP_H};
use crate::app::App;
use crate::render::theme::Theme;
use crate::settings::{UI_SCALE_MAX, UI_SCALE_MIN, TYPO_PRESETS, TYPO_SLOTS};
use crate::ui::{Color, Edit, Icon, Pos, Rect, Style, Ui};

const ROW_H: f32 = 54.0;

fn card_bg(st: &Style) -> Color {
    if st.panel.r() < 128 {
        st.card
    } else {
        Color::white()
    }
}

impl App {
    pub fn draw_settings(&mut self, ui: &mut Ui, _th: &Theme, st: &Style, from_reader: bool) {
        self.screen_bg(ui, st);
        let title = match self.settings_sub {
            1 => "正文字体",
            2 => "数据备份",
            3 => "排版方案",
            _ => "设置",
        };
        self.top_bar(ui, title, st.panel, st.text, &[]);
        let w = ui.w;
        let h = ui.h;
        let body = Rect::new(0.0, TOP_H, w, (h - TOP_H).max(1.0));
        match self.settings_sub {
            1 => self.settings_fonts(ui, st, body),
            2 => self.settings_backups(ui, st, body),
            3 => self.settings_slots(ui, st, body),
            _ => self.settings_main(ui, st, body, from_reader),
        }
    }

    fn group_title(ui: &mut Ui, st: &Style, y: f32, s: &str) -> f32 {
        ui.text_left(s, 22.0, y + 14.0, 13.0, st.dim, false);
        y + 30.0
    }

    fn card(ui: &mut Ui, st: &Style, y: f32, w: f32, rows: usize) -> Rect {
        let r = Rect::new(12.0, y, (w - 24.0).max(100.0), rows as f32 * ROW_H + 8.0);
        ui.fill_round_rect(r, 12.0, card_bg(st));
        r
    }

    /// 数字步进行：标签 +（− 数值 +）步进器。返回新值（未改动为 None）。
    #[allow(clippy::too_many_arguments)]
    fn s_step(
        &mut self,
        ui: &mut Ui,
        st: &Style,
        y: f32,
        w: f32,
        label: &str,
        sub: &str,
        id: u64,
        value: f32,
        min: f32,
        max: f32,
        step: f32,
        fmt: u8,
    ) -> Option<f32> {
        let rr = Rect::new(12.0, y, (w - 24.0).max(100.0), ROW_H);
        ui.text_left(label, 22.0, if sub.is_empty() { rr.cy() } else { rr.y + 19.0 }, 15.0, st.text, false);
        if !sub.is_empty() {
            let s = ui.fit_text(sub, (rr.w - 220.0).max(40.0), 11.5, false);
            ui.text_left(&s, 22.0, rr.y + 38.0, 11.5, st.dim, false);
        }
        let vstr = match fmt {
            0 => format!("{:.0}", value),
            1 => format!("{:.1}", value),
            _ => format!("{:.2}", value),
        };
        let r = Rect::new(rr.right() - 204.0, rr.y + 5.0, 192.0, 44.0);
        let act = ui.stepper(id, r, &vstr, value > min + step * 0.4, value < max - step * 0.4, st);
        if act == 0 {
            None
        } else {
            Some((((value + act as f32 * step).clamp(min, max)) * 1000.0).round() / 1000.0)
        }
    }

    fn sep(ui: &mut Ui, st: &Style, y: f32, w: f32) {
        ui.fill_rect(Rect::new(26.0, y, (w - 52.0).max(10.0), 0.5), st.line);
    }

    // ---------------- 子页 0：主设置 ----------------

    fn settings_main(&mut self, ui: &mut Ui, st: &Style, body: Rect, from_reader: bool) {
        let w = ui.w;
        let now = self.time;
        let desktop = !cfg!(target_os = "android");
        let android = cfg!(target_os = "android");
        let g1 = 2 + if desktop { 2 } else { 0 };
        // 数据与系统卡：立即备份 / 从备份恢复 / 字体目录 / 关于（桌面 4 行，安卓多一行「存储权限」）
        let g4 = 4 + if android { 1 } else { 0 };
        // 底部多留 46dp：安卓系统导航栏 / 手势条会盖住屏幕最下沿，留出可把「关于」整行滚上来的余量
        let content_h = 12.0 + 30.0 + (g1 as f32 * ROW_H + 8.0) + 14.0 + 30.0 + (3.0 * ROW_H + 8.0) + 14.0 + 30.0 + (2.0 * ROW_H + 8.0) + 14.0 + 30.0 + (g4 as f32 * ROW_H + 8.0) + 30.0 + 46.0;
        ui.push_clip(body);
        { let mut __sc = self.settings_scroll; self.list_scroll(ui, body, content_h, &mut __sc); self.settings_scroll = __sc; }
        let mut y = body.y + 10.0 - self.settings_scroll;

        // ---- 显示与操作
        y = Self::group_title(ui, st, y, "显示与操作");
        let mut card = Self::card(ui, st, y, w, g1);
        let mut ry = card.y + 4.0;
        let mut idx = 0usize;
        // 界面缩放
        let scaled = self.ui_scale_shown();
        if let Some(v) = self.s_step(ui, st, ry, w, "界面缩放", "工具栏、菜单与文字整体放大缩小", wid("set_uiscale", 0), scaled * 100.0, UI_SCALE_MIN * 100.0, UI_SCALE_MAX * 100.0, 5.0, 0) {
            // 走防抖：连续点 +/− 只更新数字，空闲 80ms 后一次性应用 scale，避免每一下都重栅格化整页字形。
            self.queue_ui_scale((v / 100.0).clamp(UI_SCALE_MIN, UI_SCALE_MAX));
        }
        ry += ROW_H;
        idx += 1;
        if desktop {
            Self::sep(ui, st, ry, w);
            ui.text_left("窗口置顶", 22.0, ry + ROW_H * 0.5, 15.0, st.text, false);
            let r = Rect::new(card.right() - 72.0, ry + 11.0, 56.0, 32.0);
            let nv = ui.toggle(wid("set_top", 0), r, self.settings.top, ACCENT);
            if nv != self.settings.top {
                self.settings.top = nv;
                self.queue_settings_save();
                self.apply_top();
            }
            ry += ROW_H;
            idx += 1;
            Self::sep(ui, st, ry, w);
            ui.text_left("无边框化", 22.0, ry + ROW_H * 0.5, 15.0, st.text, false);
            let r = Rect::new(card.right() - 72.0, ry + 11.0, 56.0, 32.0);
            let nv = ui.toggle(wid("set_borderless", 0), r, self.settings.borderless, ACCENT);
            if nv != self.settings.borderless {
                self.settings.borderless = nv;
                self.queue_settings_save();
                self.apply_window_border();
                self.redraw();
            }
            ry += ROW_H;
            idx += 1;
        }
        let _ = idx;
        Self::sep(ui, st, ry, w);
        let cur = self.settings.bright.clamp(crate::settings::BRIGHT_MIN, crate::settings::BRIGHT_MAX);
        ui.text_left("阅读亮度", 22.0, ry + ROW_H * 0.5, 15.0, st.text, false);
        let r = Rect::new(card.right() - 204.0, ry + 5.0, 192.0, 44.0);
        let act = ui.stepper(wid("set_bright", 0), r, &format!("{}%", (cur * 100.0).round() as i32), cur > crate::settings::BRIGHT_MIN + 0.001, cur < crate::settings::BRIGHT_MAX - 0.001, st);
        if act != 0 {
            let nv = (cur + act as f32 * 0.10).clamp(crate::settings::BRIGHT_MIN, crate::settings::BRIGHT_MAX);
            self.settings.bright = (nv * 100.0).round() / 100.0;
            self.settings.sys_bright = false;
            self.queue_settings_save();
        }
        y = card.bottom() + 14.0;

        // ---- 阅读
        y = Self::group_title(ui, st, y, "阅读");
        card = Self::card(ui, st, y, w, 3);
        ry = card.y + 4.0;
        ui.text_left("翻页动画", 22.0, ry + ROW_H * 0.5, 15.0, st.text, false);
        let seg = Rect::new(card.right() - 208.0, ry + 8.0, 196.0, 38.0);
        if let Some(i) = ui.segmented(wid("set_anim", 0), seg, &["滑动", "仿真", "无"], (self.settings.anim as usize).min(2), st) {
            self.settings.anim = i as u8;
            self.queue_settings_save();
        }
        ry += ROW_H;
        Self::sep(ui, st, ry, w);
        if let Some(v) = self.s_step(ui, st, ry, w, "翻页热区", "左右两侧点按翻页区占屏宽的比例", wid("set_zone", 0), self.settings.zone * 100.0, crate::settings::ZONE_MIN * 100.0, crate::settings::ZONE_MAX * 100.0, 5.0, 0) {
            self.settings.zone = ((v / 100.0).clamp(crate::settings::ZONE_MIN, crate::settings::ZONE_MAX) * 1000.0).round() / 1000.0;
            if let Some(r) = &mut self.reader {
                r.zone = self.settings.zone;
            }
            self.queue_settings_save();
        }
        ry += ROW_H;
        Self::sep(ui, st, ry, w);
        ui.text_left("上滑返回书架", 22.0, ry + ROW_H * 0.5, 15.0, st.text, false);
        let nv = ui.toggle(wid("set_swipe", 0), Rect::new(card.right() - 72.0, ry + 11.0, 56.0, 32.0), self.settings.swipe_back, ACCENT);
        if nv != self.settings.swipe_back {
            self.settings.swipe_back = nv;
            self.queue_settings_save();
        }
        y = card.bottom() + 14.0;

        // ---- 排版与字体
        y = Self::group_title(ui, st, y, "排版与字体");
        card = Self::card(ui, st, y, w, 2);
        ry = card.y + 4.0;
        let fam = if self.settings.font.is_empty() { "系统默认".to_string() } else { self.settings.font.clone() };
        let row1 = Rect::new(12.0, ry, (w - 24.0).max(100.0), ROW_H);
        let resp = ui.hit(wid("set_fonts_link", 0), row1);
        if resp.down {
            ui.fill_rect(row1.inset(4.0), st.press);
        }
        ui.text_left("正文字体", 22.0, ry + 19.0, 15.0, st.text, false);
        let fs = format!("当前：{}", ui.fit_text(&fam, (row1.w - 120.0).max(40.0), 11.5, false));
        ui.text_left(&fs, 22.0, ry + 38.0, 11.5, st.dim, false);
        ui.icon(Icon::ChevronRight, card.right() - 20.0, ry + ROW_H * 0.5, 16.0, st.faint, 1.8);
        if resp.clicked {
            self.settings_sub = 1;
            self.font_scroll = 0.0;
            self.settings_scroll = 0.0;
        }
        ry += ROW_H;
        Self::sep(ui, st, ry, w);
        let row2 = Rect::new(12.0, ry, (w - 24.0).max(100.0), ROW_H);
        let resp = ui.hit(wid("set_slots_link", 0), row2);
        if resp.down {
            ui.fill_rect(row2.inset(4.0), st.press);
        }
        ui.text_left("排版方案", 22.0, ry + 19.0, 15.0, st.text, false);
        let sum = format!("行距 {:.2} · 段距 {:.1} · 缩进 {:.0} 字 · 边距 {:.0}/{:.0}", self.settings.spacing, self.settings.para_gap, self.settings.indent, self.settings.pad_x, self.settings.pad_y);
        let sum = ui.fit_text(&sum, (row1.w - 120.0).max(40.0), 11.5, false);
        ui.text_left(&sum, 22.0, ry + 38.0, 11.5, st.dim, false);
        ui.icon(Icon::ChevronRight, card.right() - 20.0, ry + ROW_H * 0.5, 16.0, st.faint, 1.8);
        if resp.clicked {
            self.settings_sub = 3;
            self.settings_scroll = 0.0;
            self.slot_edit = None;
        }
        y = card.bottom() + 14.0;

        // ---- 数据
        y = Self::group_title(ui, st, y, "数据与系统");
        card = Self::card(ui, st, y, w, g4);
        ry = card.y + 4.0;
        let mut r_idx = 0usize;
        // 立即备份
        {
            let rr = Rect::new(12.0, ry, (w - 24.0).max(100.0), ROW_H);
            let resp = ui.hit(wid("set_backup_now", 0), rr);
            if resp.down {
                ui.fill_rect(rr.inset(4.0), st.press);
            }
            ui.text_left("立即备份", 22.0, ry + 19.0, 15.0, st.text, false);
            let sub = ui.fit_text(&format!("设置、书架、进度、书签与笔记 → {}", crate::settings::backup_root().display()), (rr.w - 120.0).max(40.0), 11.5, false);
            ui.text_left(&sub, 22.0, ry + 38.0, 11.5, st.dim, false);
            ui.icon(Icon::ChevronRight, card.right() - 20.0, ry + ROW_H * 0.5, 16.0, st.faint, 1.8);
            if resp.clicked {
                match crate::settings::backup_now() {
                    Ok(p) => self.toast(format!("已备份：{}", p.display())),
                    Err(e) => self.error = Some(format!("备份失败：{e}")),
                }
            }
            ry += ROW_H;
            r_idx += 1;
        }
        // 从备份恢复
        Self::sep(ui, st, ry, w);
        {
            let rr = Rect::new(12.0, ry, (w - 24.0).max(100.0), ROW_H);
            let resp = ui.hit(wid("set_backups_link", 0), rr);
            if resp.down {
                ui.fill_rect(rr.inset(4.0), st.press);
            }
            let n = self.backups.as_ref().map(|v| v.len()).unwrap_or(0);
            ui.text_left("从备份恢复", 22.0, ry + ROW_H * 0.5, 15.0, st.text, false);
            ui.text_right(&format!("{n} 个备份"), card.right() - 36.0, ry + ROW_H * 0.5, 12.5, st.dim, false);
            ui.icon(Icon::ChevronRight, card.right() - 20.0, ry + ROW_H * 0.5, 16.0, st.faint, 1.8);
            if resp.clicked {
                self.backups = Some(crate::settings::backups());
                self.settings_sub = 2;
                self.backups_scroll = 0.0;
                self.settings_scroll = 0.0;
            }
            ry += ROW_H;
            r_idx += 1;
        }
        // 字体目录
        Self::sep(ui, st, ry, w);
        {
            let rr = Rect::new(12.0, ry, (w - 24.0).max(100.0), ROW_H);
            let resp = ui.hit(wid("set_fontdir", 0), rr);
            if resp.down {
                ui.fill_rect(rr.inset(4.0), st.press);
            }
            let dir = crate::settings::fonts_dirs().first().map(|p| p.display().to_string()).unwrap_or_default();
            ui.text_left("字体目录", 22.0, ry + 19.0, 15.0, st.text, false);
            let sub = ui.fit_text(&format!("{dir}（点一下复制路径）"), (rr.w - 60.0).max(40.0), 11.5, false);
            ui.text_left(&sub, 22.0, ry + 38.0, 11.5, st.dim, false);
            if resp.clicked {
                self.clip_set(&dir);
                self.toast("字体目录路径已复制");
            }
            ry += ROW_H;
            r_idx += 1;
        }
        if android {
            Self::sep(ui, st, ry, w);
            let rr = Rect::new(12.0, ry, (w - 24.0).max(100.0), ROW_H);
            let resp = ui.hit(wid("set_perm", 0), rr);
            if resp.down {
                ui.fill_rect(rr.inset(4.0), st.press);
            }
            let ok = crate::platform::perm::has_storage_permission();
            ui.text_left("存储权限", 22.0, ry + 19.0, 15.0, st.text, false);
            let sub = if ok { "已授权：可扫描并导入手机存储里的 EPUB".to_string() } else { "未授权：点此去系统设置授权".to_string() };
            ui.text_left(&sub, 22.0, ry + 38.0, 11.5, if ok { st.dim } else { st.danger }, false);
            if resp.clicked && !ok {
                crate::platform::perm::request_storage_permission();
            }
            ry += ROW_H;
            r_idx += 1;
        }
        Self::sep(ui, st, ry, w);
        {
            let rr = Rect::new(12.0, ry, (w - 24.0).max(100.0), ROW_H);
            let resp = ui.hit(wid("set_about", 0), rr);
            if resp.down {
                ui.fill_rect(rr.inset(4.0), st.press);
            }
            ui.text_left("关于", 22.0, ry + 19.0, 15.0, st.text, false);
            let sub = format!("Sumire EPUB Reader · 自研 CPUI 界面（无 egui）· 书架 {} 本", self.lib.entries.len());
            let sub = ui.fit_text(&sub, (rr.w - 40.0).max(40.0), 11.5, false);
            ui.text_left(&sub, 22.0, ry + 38.0, 11.5, st.dim, false);
            if resp.clicked {
                self.toast("Sumire EPUB · iReader 7.4 界面复刻");
            }
        }
        let _ = (r_idx, from_reader, now);
        ui.pop_clip();
    }

    // ---------------- 子页 1：正文字体 ----------------

    fn settings_fonts(&mut self, ui: &mut Ui, st: &Style, body: Rect) {
        let w = ui.w;
        // 顶部提示 + 重新扫描按钮
        let top = Rect::new(0.0, body.y, w, 58.0);
        ui.fill_rect(top, st.panel);
        let hint = ui.fit_text("把 .ttf / .otf 放进字体目录后点右侧「刷新」", w - 120.0, 12.5, false);
        ui.text_left(&hint, 16.0, top.cy(), 12.5, st.dim, false);
        if ui.text_button(wid("font_refresh", 0), Rect::new(w - 76.0, top.y + 9.0, 64.0, 40.0), "刷新", ACCENT, st.press, 14.0, true) {
            let db = crate::platform::font_db();
            self.fonts_list = super::font_families(&db);
            self.font_db = std::sync::Arc::new(db);
            self.reload_fonts();
            self.toast(format!("字体库已刷新，共 {} 个字体族", self.fonts_list.len()));
        }
        ui.fill_rect(Rect::new(0.0, top.bottom(), w, 0.5), st.line);
        let list = Rect::new(0.0, top.bottom(), w, (body.bottom() - top.bottom()).max(1.0));
        ui.push_clip(list);
        let n = self.fonts_list.len() + 1;
        let content_h = n as f32 * 50.0 + 16.0;
        { let mut __sc = self.font_scroll; self.list_scroll(ui, list, content_h, &mut __sc); self.font_scroll = __sc; }
        let y0 = list.y - self.font_scroll;
        let mut pick: Option<String> = None;
        for i in 0..n {
            let y = y0 + i as f32 * 50.0;
            if y + 50.0 < list.y || y > list.bottom() {
                continue;
            }
            let (fam, shown_name) = if i == 0 {
                (String::new(), "系统默认".to_string())
            } else {
                let f = self.fonts_list[i - 1].clone();
                (f.clone(), f)
            };
            let on = self.settings.font == fam;
            let rr = Rect::new(0.0, y, w, 50.0);
            let resp = ui.hit(wid("font_row", i as i64), rr);
            if resp.down {
                ui.fill_rect(rr, st.press);
            }
            let shown = ui.fit_text(&shown_name, w - 76.0, 15.0, on);
            ui.text_left(&shown, 18.0, rr.cy(), 15.0, if on { ACCENT } else { st.text }, on);
            if on {
                ui.icon(Icon::Check, w - 30.0, rr.cy(), 17.0, ACCENT, 2.2);
            }
            ui.fill_rect(Rect::new(18.0, rr.bottom() - 0.5, w - 18.0, 0.5), st.line);
            if resp.clicked {
                pick = Some(fam);
            }
        }
        ui.pop_clip();
        if let Some(f) = pick {
            if self.settings.font != f {
                self.settings.font = f;
                self.queue_settings_save();
                self.reload_fonts();
                self.mark_read_style(self.time);
                let name = if self.settings.font.is_empty() { "系统默认".to_string() } else { self.settings.font.clone() };
                self.toast(format!("正文字体：{name}"));
            }
        }
    }

    // ---------------- 子页 2：数据备份 ----------------

    fn settings_backups(&mut self, ui: &mut Ui, st: &Style, body: Rect) {
        let w = ui.w;
        let h = ui.h;
        // 顶部操作条
        let top = Rect::new(0.0, body.y, w, 62.0);
        ui.fill_rect(top, st.panel);
        let br = Rect::new(16.0, top.y + 11.0, (w * 0.5 - 20.0).max(100.0), 40.0);
        if ui.button(wid("bk_now", 0), br, "立即备份", ACCENT, Color::white(), 14.0, 8.0) {
            match crate::settings::backup_now() {
                Ok(p) => {
                    self.toast(format!("已备份：{}", p.display()));
                    self.backups = Some(crate::settings::backups());
                    self.backups_scroll = 0.0;
                }
                Err(e) => self.error = Some(format!("备份失败：{e}")),
            }
        }
        let br2 = Rect::new((w * 0.5 + 4.0).max(16.0), top.y + 11.0, (w * 0.5 - 20.0).max(100.0), 40.0);
        if ui.button(wid("bk_refresh", 0), br2, "刷新列表", st.card, st.text, 14.0, 8.0) {
            self.backups = Some(crate::settings::backups());
            self.backups_scroll = 0.0;
        }
        ui.fill_rect(Rect::new(0.0, top.bottom(), w, 0.5), st.line);
        if self.backups.is_none() {
            self.backups = Some(crate::settings::backups());
        }
        let items: Vec<(String, std::path::PathBuf)> = self.backups.clone().unwrap_or_default();
        let list = Rect::new(0.0, top.bottom(), w, (body.bottom() - top.bottom()).max(1.0));
        if items.is_empty() {
            ui.text_center("还没有备份", w * 0.5, list.y + 90.0, 15.0, st.dim, false);
            ui.text_center("点上方「立即备份」把设置、书架、进度、书签与笔记存到备份目录", w * 0.5, list.y + 118.0, 12.0, st.faint, false);
            return;
        }
        // 底部说明 + 列表
        let note_h = 44.0;
        let list_h = (list.h - note_h).max(1.0);
        let row_h = 76.0;
        let content_h = items.len() as f32 * row_h + 12.0;
        let view = Rect::new(0.0, list.y, w, list_h);
        ui.push_clip(view);
        { let mut __sc = self.backups_scroll; self.list_scroll(ui, view, content_h, &mut __sc); self.backups_scroll = __sc; }
        let y0 = view.y - self.backups_scroll;
        let mut restore: Option<(String, std::path::PathBuf)> = None;
        for (i, (name, path)) in items.iter().enumerate() {
            let y = y0 + i as f32 * row_h;
            if y + row_h < view.y || y > view.bottom() {
                continue;
            }
            let rr = Rect::new(12.0, y + 4.0, w - 24.0, row_h - 8.0);
            ui.fill_round_rect(rr, 10.0, card_bg(st));
            let shown = ui.fit_text(name, rr.w - 116.0, 14.5, false);
            ui.text_left(&shown, rr.x + 14.0, rr.y + 24.0, 14.5, st.text, false);
            let sub = ui.fit_text(&path.to_string_lossy(), rr.w - 116.0, 11.0, false);
            ui.text_left(&sub, rr.x + 14.0, rr.y + 46.0, 11.0, st.dim, false);
            if ui.button(wid("bk_restore", i as i64), Rect::new(rr.right() - 88.0, rr.y + 16.0, 76.0, 36.0), "恢复", st.card, ACCENT, 13.5, 8.0) {
                restore = Some((name.clone(), path.clone()));
            }
        }
        ui.pop_clip();
        ui.fill_rect(Rect::new(0.0, h - note_h, w, 0.5), st.line);
        ui.text_left("恢复会覆盖当前的设置 / 书架 / 进度 / 书签 / 笔记，恢复后立即重新载入。", 16.0, h - note_h * 0.5, 11.5, st.dim, false);
        if let Some((name, path)) = restore {
            match crate::settings::restore_from(&path) {
                Ok(()) => {
                    self.settings = crate::settings::Settings::load();
                    self.progress = crate::settings::Progress::load();
                    self.marks = crate::settings::Bookmarks::load();
                    self.notes = crate::settings::Highlights::load();
                    self.lib = crate::library::Library::scan();
                    self.settings_sub = 0;
                    self.settings_scroll = 0.0;
                    self.backups = Some(crate::settings::backups());
                    self.page_cache.clear();
                    self.canvas = None;
                    self.invalidate_canvas();
                    self.toast(format!("已恢复备份：{name}"));
                }
                Err(e) => self.error = Some(format!("恢复失败：{e}")),
            }
        }
    }

    // ---------------- 子页 3：排版方案（预设 / 自定义槽位） ----------------

    fn settings_slots(&mut self, ui: &mut Ui, st: &Style, body: Rect) {
        let w = ui.w;
        let now = self.time;
        let content_h = 620.0;
        ui.push_clip(body);
        { let mut __sc = self.settings_scroll; self.list_scroll(ui, body, content_h, &mut __sc); self.settings_scroll = __sc; }
        let mut y = body.y + 10.0 - self.settings_scroll;
        // 当前排版摘要
        let sum = format!(
            "当前：行距 {:.2} · 段距 {:.1} · 缩进 {:.0} 字 · 左右边距 {:.0} · 上下边距 {:.0}",
            self.settings.spacing, self.settings.para_gap, self.settings.indent, self.settings.pad_x, self.settings.pad_y
        );
        ui.text_block(&sum, 20.0, y, w - 40.0, 12.5, 18.0, st.dim, false);
        y += 44.0;

        // 预设三档
        y = Self::group_title(ui, st, y, "预设排版");
        let cur_preset = self.settings.preset_index();
        for (i, p) in TYPO_PRESETS.iter().enumerate() {
            let rr = Rect::new(12.0, y, w - 24.0, 62.0);
            ui.fill_round_rect(rr, 10.0, card_bg(st));
            let on = cur_preset == Some(i) && !self.settings.typo_custom;
            ui.text_left(p.name, rr.x + 14.0, rr.y + 21.0, 15.5, if on { ACCENT } else { st.text }, on);
            let sub = format!("行距 {:.2} · 段距 {:.1} · 缩进 {:.0} 字 · 边距 {:.0}/{:.0}", p.spacing, p.para_gap, p.indent, p.pad_x, p.pad_y);
            let sub = ui.fit_text(&sub, rr.w - 110.0, 11.5, false);
            ui.text_left(&sub, rr.x + 14.0, rr.y + 44.0, 11.5, st.dim, false);
            if ui.button(wid("slot_preset", i as i64), Rect::new(rr.right() - 82.0, rr.y + 13.0, 70.0, 36.0), if on { "已用" } else { "应用" }, if on { st.card } else { ACCENT }, if on { st.dim } else { Color::white() }, 13.5, 8.0) && !on {
                self.settings.apply_preset(i);
                self.queue_settings_save();
                self.mark_read_style(now);
                self.toast(format!("已应用预设：{}", p.name));
            }
            y += 68.0;
        }
        y += 6.0;

        // 自定义槽位
        y = Self::group_title(ui, st, y, "自定义方案（3 个槽位）");
        for i in 0..TYPO_SLOTS {
            let rr = Rect::new(12.0, y, w - 24.0, 96.0);
            ui.fill_round_rect(rr, 10.0, card_bg(st));
            let used = self.settings.typo_slot_name(i).map(|s| s.to_string());
            let editing = matches!(&self.slot_edit, Some((k, _)) if *k == i);
            if editing {
                // 命名输入：槽位名 + 取消 / 确定
                let mut ed = match self.slot_edit.take() {
                    Some((_, e)) => e,
                    None => Edit::default(),
                };
                let f = self.note_focus_for_slot(i);
                let inp = Rect::new(rr.x + 12.0, rr.y + 12.0, rr.w - 136.0, 38.0);
                let clicked = ui.text_input(wid("slot_name", i as i64), inp, &mut ed, "方案名称（留空自动命名）", f, st, 14.0);
                let mut focus_next = f;
                if clicked {
                    focus_next = true;
                }
                if focus_next {
                    self.ime_want = Some(Pos { x: inp.x + 12.0, y: inp.y + 38.0 });
                    ed.handle(&ui.input.keys, &ui.input.text, false);
                    if ui.input.keys.iter().any(|k| matches!(k, crate::ui::Key::Escape)) {
                        focus_next = false;
                    }
                }
                let mut commit = ui.button(wid("slot_ok", i as i64), Rect::new(rr.right() - 118.0, rr.y + 24.0, 54.0, 34.0), "确定", ACCENT, Color::white(), 13.5, 8.0);
                let cancel = ui.button(wid("slot_cancel", i as i64), Rect::new(rr.right() - 60.0, rr.y + 24.0, 52.0, 34.0), "取消", st.card, st.text, 13.5, 8.0);
                if ui.input.keys.iter().any(|k| matches!(k, crate::ui::Key::Enter)) && focus_next {
                    commit = true;
                }
                if commit {
                    if let Some(sl) = self.settings.typo_slots.get_mut(i) {
                        sl.name = ed.buf.trim().to_string();
                    }
                    self.settings.save_typo_slot(i);
                    self.queue_settings_save();
                    self.slot_focus = None;
                    self.settings_scroll += 0.0;
                    self.toast(format!("已保存到槽位 {}：{}", i + 1, self.settings.typo_slot_name(i).unwrap_or("").to_string()));
                    self.mark_read_style(now);
                } else if cancel {
                    self.slot_focus = None;
                } else {
                    self.slot_focus = Some((i, focus_next));
                    self.slot_edit = Some((i, ed));
                }
            } else {
                let (name, sub) = match &used {
                    Some(n) => {
                        let s = self.settings.typo_slots.get(i);
                        let sub = s
                            .map(|s| format!("行距 {:.2} · 段距 {:.1} · 缩进 {:.0} · 边距 {:.0}/{:.0}", s.spacing, s.para_gap, s.indent, s.pad_x, s.pad_y))
                            .unwrap_or_default();
                        (n.clone(), sub)
                    }
                    None => ("空槽位".to_string(), "先调好排版，再点「保存当前」".to_string()),
                };
                let on = self.settings.matches_typo_slot(i);
                ui.text_left(&name, rr.x + 14.0, rr.y + 22.0, 15.0, if on { ACCENT } else { st.text }, on);
                let sub = ui.fit_text(&sub, rr.w - 32.0, 11.5, false);
                ui.text_left(&sub, rr.x + 14.0, rr.y + 44.0, 11.5, st.dim, false);
                // 三个小按钮：保存当前 / 应用 / 清空
                let bw = ((rr.w - 40.0) / 3.0).min(92.0);
                let by = rr.y + 62.0;
                let r_save = Rect::new(rr.x + 12.0, by, bw, 26.0);
                let r_apply = Rect::new(r_save.right() + 6.0, by, bw, 26.0);
                let r_clear = Rect::new(r_apply.right() + 6.0, by, bw, 26.0);
                if ui.text_button(wid("slot_save", i as i64), r_save, "保存当前", st.dim, st.press, 12.0, false) {
                    let mut e = Edit::default();
                    if let Some(n) = &used {
                        e.set(n);
                    }
                    self.slot_edit = Some((i, e));
                    self.slot_focus = Some((i, true));
                    self.settings_scroll += 0.0;
                }
                if used.is_some() {
                    if ui.text_button(wid("slot_apply", i as i64), r_apply, if on { "已应用" } else { "应用" }, ACCENT, st.press, 12.0, on) && !on {
                        self.settings.apply_typo_slot(i);
                        self.queue_settings_save();
                        self.mark_read_style(now);
                        self.toast(format!("已应用方案：{}", used.clone().unwrap_or_default()));
                    }
                    if ui.text_button(wid("slot_clear", i as i64), r_clear, "清空", st.danger, st.press, 12.0, false) {
                        self.settings.clear_typo_slot(i);
                        self.queue_settings_save();
                        self.toast(format!("已清空槽位 {}", i + 1));
                    }
                }
            }
            y += 104.0;
        }
        ui.pop_clip();
    }

    /// 槽位命名输入框的焦点：`slot_focus == Some((i, true))`。
    fn note_focus_for_slot(&self, i: usize) -> bool {
        matches!(self.slot_focus, Some((k, true)) if k == i)
    }
}