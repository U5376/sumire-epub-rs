//! 导入页（整屏）：两页签「智能导书 / 手机目录」。
//! 顶栏：返回 + 排序（点按循环切换排序方式）+ 刷新；底部：导入进度 / 导入按钮。

use super::{human_size, wid, ACCENT, TOP_H};
use crate::app::{App, View};
use crate::importer::ImportSort;
use crate::ui::{Color, Icon, Rect, Style, Ui};
use std::collections::HashSet;
use std::path::PathBuf;

impl App {
    pub fn draw_import(&mut self, ui: &mut Ui, st: &Style) {
        self.screen_bg(ui, st);
        let w = ui.w;
        let h = ui.h;
        let Some(mut imp) = self.import.take() else {
            self.view = View::Shelf;
            self.redraw();
            return;
        };
        // 已经在书架里的书：列表里直接显示绿色勾 + 「已导入」，不再只是一个空白圆圈。
        // 书架里登记的是 canonicalize 后的路径（Windows 可能带 \\?\ 前缀、大小写也可能不同），
        // 这里按规范化后的路径键比较，避免同一个文件因为写法不同识别不到。
        fn norm_path(p: &std::path::Path) -> String {
            let s = p.to_string_lossy();
            let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
            if cfg!(windows) {
                s.replace('/', "\\").to_lowercase()
            } else {
                s.to_string()
            }
        }
        let imported_paths: HashSet<String> = self.lib.entries.iter().map(|e| norm_path(&e.path)).collect();
        // 已在书架里的书不能再被选中 / 导入：清掉之前残留的选择，点击与全选都跳过它们。
        imp.sel.retain(|p| !imported_paths.contains(&norm_path(p)));
        imp.dir_sel.retain(|p| !imported_paths.contains(&norm_path(p)));
        let mut close_to_shelf = false;
        let mut start_files: Option<Vec<PathBuf>> = None;
        let mut start_dir: Option<(PathBuf, String)> = None;
        let mut pick_desktop = false;
        let mut refresh_ui = false;

        // ---- 顶栏
        let title = if imp.tab == 0 { "智能导书" } else { "手机目录" };
        ui.fill_rect(Rect::new(0.0, 0.0, w, TOP_H), super::SHELF_BLUE);
        if ui.icon_button(wid("imp_back", 0), Rect::new(0.0, 0.0, 48.0, TOP_H), Icon::Back, Color::white(), 22.0) {
            close_to_shelf = true;
        }
        ui.text_center(title, w * 0.5, TOP_H * 0.5, 19.0, Color::white(), true);
        // 排序（点按循环）
        let sort_lab = imp.sort.name();
        if ui.text_button(wid("imp_sort", 0), Rect::new(w - 148.0, 0.0, 76.0, TOP_H), sort_lab, Color::white(), Color::rgba(255, 255, 255, 36), 13.0, false) {
            let cur = ImportSort::ALL.iter().position(|s| *s == imp.sort).unwrap_or(0);
            let next = ImportSort::ALL[(cur + 1) % ImportSort::ALL.len()];
            imp.set_sort(next);
        }
        if ui.icon_button(wid("imp_refresh", 0), Rect::new(w - 48.0, 0.0, 48.0, TOP_H), Icon::Refresh, Color::white(), 20.0) {
            refresh_ui = true;
        }

        // ---- 页签
        let tab_r = Rect::new(0.0, TOP_H, w, 44.0);
        ui.fill_rect(tab_r, st.panel);
        ui.fill_rect(Rect::new(0.0, tab_r.bottom() - 0.5, w, 0.5), st.line);
        if let Some(i) = super::tab_row(ui, "imp_tab", tab_r, &["智能导书", "手机目录"], imp.tab, st) {
            if i != imp.tab {
                imp.tab = i;
                imp.highlight = None;
                imp.locate_scroll = false;
                if i == 1 && imp.view.files.is_empty() && imp.view.dirs.is_empty() && imp.view.error.is_none() {
                    imp.navigate(imp.dir.clone());
                }
            }
        }
        let top_y = tab_r.bottom();

        // ---- 导入中 / 完成提示条
        let mut y = top_y;
        if imp.importing {
            let bh = 62.0;
            let pr = Rect::new(0.0, y, w, bh);
            ui.fill_rect(pr, st.panel);
            let total = imp.total.max(1);
            let line = format!("正在导入 {}/{}：{}", imp.done.min(total), total, ui.fit_text(&imp.current, w - 160.0, 13.0, false));
            ui.text_left(&line, 16.0, pr.y + 20.0, 13.0, st.text, false);
            let track = Rect::new(16.0, pr.y + 38.0, w - 32.0, 5.0);
            ui.fill_round_rect(track, 2.5, Color::rgba(128, 132, 140, 80));
            let frac = (imp.done as f32 / total as f32).clamp(0.0, 1.0);
            ui.fill_round_rect(Rect::new(track.x, track.y, (track.w * frac).max(3.0), 5.0), 2.5, ACCENT);
            ui.fill_rect(Rect::new(0.0, pr.bottom() - 0.5, w, 0.5), st.line);
            y += bh;
        }

        let body = Rect::new(0.0, y, w, (h - y - 58.0).max(1.0));
        // ---- 底栏
        let bar = Rect::new(0.0, h - 58.0, w, 58.0);

        if imp.tab == 0 {
            // ============ 智能导书 ============
            // 工具行：统计 + 全选 + 桌面选文件
            let info_r = Rect::new(0.0, y, w, 46.0);
            ui.fill_rect(info_r, st.panel);
            let n = imp.found.len();
            let avail = imp
                .found
                .iter()
                .filter(|f| !imported_paths.contains(&norm_path(&f.path)))
                .count();
            let sel_n = imp.sel.len();
            let stat = format!("找到 {n} 本 · 已选 {sel_n} 本");
            ui.text_left(&stat, 16.0, info_r.cy(), 13.0, st.dim, false);
            let all = avail > 0 && sel_n >= avail;
            let all_r = Rect::new(w - 190.0, info_r.y + 4.0, 84.0, 38.0);
            if ui.text_button(wid("imp_selall", 0), all_r, if all { "取消全选" } else { "全选" }, ACCENT, st.press, 13.0, true) {
                if all {
                    imp.sel.clear();
                } else {
                    imp.sel = imp
                        .found
                        .iter()
                        .filter(|f| !imported_paths.contains(&norm_path(&f.path)))
                        .map(|f| f.path.clone())
                        .collect();
                }
            }
            if !cfg!(target_os = "android") {
                let pick_r = Rect::new(w - 104.0, info_r.y + 4.0, 92.0, 38.0);
                if ui.text_button(wid("imp_pick", 0), pick_r, "选文件…", st.text, st.press, 13.0, false) {
                    pick_desktop = true;
                }
            }
            ui.fill_rect(Rect::new(0.0, info_r.bottom() - 0.5, w, 0.5), st.line);
            let list = Rect::new(0.0, info_r.bottom(), w, (body.bottom() - info_r.bottom()).max(1.0));
            if imp.scanning && imp.found.is_empty() {
                ui.text_center("正在扫描 EPUB 文件…", w * 0.5, list.y + 100.0, 15.0, st.dim, false);
            } else if imp.found.is_empty() {
                ui.text_center("没有找到 EPUB 文件", w * 0.5, list.y + 90.0, 15.0, st.dim, false);
                ui.text_center("把 EPUB 放进手机存储或书籍目录后点右上角刷新", w * 0.5, list.y + 118.0, 12.0, st.faint, false);
            } else {
                ui.push_clip(list);
                let row_h = 62.0;
                let content_h = n as f32 * row_h + 10.0;
                // 从详情位置条跳转过来：把书滚到可见位置（约 1/3 高度处）
                if imp.locate_scroll && imp.tab == 0 {
                    if let Some(hp) = &imp.highlight {
                        if let Some(i) = imp.found.iter().position(|f| &f.path == hp) {
                            let ty = i as f32 * row_h;
                            self.view_scroll = (ty - list.h * 0.35).clamp(0.0, (content_h - list.h).max(0.0));
                        }
                    }
                    imp.locate_scroll = false;
                }
                // 滚动状态复用 my_scroll；进入导入页时归零
                { let mut __sc = self.view_scroll; self.list_scroll(ui, list, content_h, &mut __sc); self.view_scroll = __sc; }
                let y0 = list.y - self.view_scroll;
                for (i, f) in imp.found.iter().enumerate() {
                    let ry = y0 + i as f32 * row_h;
                    if ry + row_h < list.y || ry > list.bottom() {
                        continue;
                    }
                    let rr = Rect::new(0.0, ry, w, row_h);
                    let is_imp = imported_paths.contains(&norm_path(&f.path));
                    let resp = ui.hit(wid("imp_row", i as i64), rr);
                    if resp.down && !is_imp {
                        ui.fill_rect(rr, st.press);
                    }
                    let on = !is_imp && imp.sel.contains(&f.path);
                    let mark_col = if on { ACCENT } else { Color::rgb(64, 172, 104) };
                    super::check_mark(ui, 26.0, rr.cy(), on || is_imp, mark_col);
                    if is_imp {
                        ui.text_right("已导入", w - 12.0, rr.y + 21.0, 11.5, Color::rgb(64, 172, 104), false);
                    }
                    let name_w = if is_imp { w - 140.0 } else { w - 86.0 };
                    let name = ui.fit_text(&f.name(), name_w, 14.5, false);
                    ui.text_left(&name, 50.0, rr.y + 21.0, 14.5, st.text, false);
                    let src = format!("{} · {}", f.from_name(), human_size(f.size));
                    let src = ui.fit_text(&src, name_w, 12.0, false);
                    ui.text_left(&src, 50.0, rr.y + 43.0, 12.0, st.dim, false);
                    ui.fill_rect(Rect::new(50.0, rr.bottom() - 0.5, w - 50.0, 0.5), st.line);
                    // 详情位置条跳转定位：蓝框标出这本书（iReader 7.4 样式）
                    if imp.highlight.as_ref().is_some_and(|p| p == &f.path) {
                        let br = Rect::new(6.0, rr.y + 3.0, w - 12.0, row_h - 6.0);
                        ui.fill_round_rect(br, 4.0, Color::rgba(101, 167, 255, 28));
                        ui.stroke_round_rect(br, 4.0, 2.0, ACCENT);
                    }
                    if resp.clicked && !is_imp {
                        if on {
                            imp.sel.remove(&f.path);
                        } else {
                            imp.sel.insert(f.path.clone());
                        }
                    }
                }
                ui.pop_clip();
            }
            // 底栏
            ui.fill_rect(bar, st.panel);
            ui.fill_rect(Rect::new(0.0, bar.y, w, 0.5), st.line);
            let cnt = imp.sel.len();
            if !cfg!(target_os = "android") {
                let btn = Rect::new(16.0, bar.y + 9.0, 140.0, 40.0);
                if ui.button(wid("imp_addfile", 0), btn, "添加文件…", st.card, st.text, 14.0, 8.0) {
                    pick_desktop = true;
                }
                let go = Rect::new(166.0, bar.y + 9.0, (w - 182.0).max(120.0), 40.0);
                let label = if cnt > 0 { format!("导入所选（{cnt}）") } else { "导入所选".to_string() };
                if ui.button(wid("imp_go", 0), go, &label, if cnt > 0 { ACCENT } else { Color::rgb(190, 194, 200) }, Color::white(), 14.5, 8.0) && cnt > 0 && !imp.importing {
                    let v: Vec<PathBuf> = imp
                        .selected_books()
                        .into_iter()
                        .filter(|p| !imported_paths.contains(&norm_path(p)))
                        .collect();
                    if !v.is_empty() {
                        start_files = Some(v);
                    }
                }
            } else {
                let go = Rect::new(16.0, bar.y + 9.0, w - 32.0, 40.0);
                let label = if cnt > 0 { format!("导入所选（{cnt}）") } else { "导入所选".to_string() };
                if ui.button(wid("imp_go", 0), go, &label, if cnt > 0 { ACCENT } else { Color::rgb(190, 194, 200) }, Color::white(), 14.5, 8.0) && cnt > 0 && !imp.importing {
                    let v: Vec<PathBuf> = imp
                        .selected_books()
                        .into_iter()
                        .filter(|p| !imported_paths.contains(&norm_path(p)))
                        .collect();
                    if !v.is_empty() {
                        start_files = Some(v);
                    }
                }
            }
        } else {
            // ============ 手机目录 ============
            let path_r = Rect::new(0.0, y, w, 48.0);
            ui.fill_rect(path_r, st.panel);
            // 上级按钮
            if let Some(parent) = imp.view.parent.clone() {
                if ui.icon_button(wid("imp_up", 0), Rect::new(0.0, path_r.y, 44.0, path_r.h), Icon::ChevronLeft, st.text, 19.0) {
                    imp.navigate(parent);
                    self.view_scroll = 0.0;
                }
            }
            let ps = imp.dir.to_string_lossy().to_string();
            let ps = ui.fit_text(&ps, w - 60.0, 12.5, false);
            ui.text_left(&ps, 46.0, path_r.cy(), 12.5, st.dim, false);
            ui.fill_rect(Rect::new(0.0, path_r.bottom() - 0.5, w, 0.5), st.line);

            let list = Rect::new(0.0, path_r.bottom(), w, (body.bottom() - path_r.bottom()).max(1.0));
            if let Some(err) = &imp.view.error {
                ui.text_center(&format!("无法读取目录：{err}"), w * 0.5, list.y + 80.0, 13.5, st.danger, false);
            }
            let dirs = imp.view.dirs.clone();
            let files = imp.view.files.clone();
            let n_dirs = dirs.len();
            let n_files = files.len();
            let row_d = 50.0;
            let row_f = 58.0;
            let content_h = n_dirs as f32 * row_d + n_files as f32 * row_f + 12.0;
            if imp.locate_scroll && imp.tab == 1 {
                if let Some(hp) = &imp.highlight {
                    if let Some(i) = files.iter().position(|f| &f.path == hp) {
                        let ty = n_dirs as f32 * row_d + i as f32 * row_f;
                        self.view_scroll = (ty - list.h * 0.35).clamp(0.0, (content_h - list.h).max(0.0));
                    }
                }
                imp.locate_scroll = false;
            }
            ui.push_clip(list);
            { let mut __sc = self.view_scroll; self.list_scroll(ui, list, content_h, &mut __sc); self.view_scroll = __sc; }
            let y0 = list.y - self.view_scroll;
            let mut nav: Option<PathBuf> = None;
            for (i, (name, path)) in dirs.iter().enumerate() {
                let ry = y0 + i as f32 * row_d;
                if ry + row_d < list.y || ry > list.bottom() {
                    continue;
                }
                let rr = Rect::new(0.0, ry, w, row_d);
                let resp = ui.hit(wid("imp_dir", i as i64), rr);
                if resp.down {
                    ui.fill_rect(rr, st.press);
                }
                ui.icon(Icon::Folder, 26.0, rr.cy(), 20.0, Color::rgb(0xF0, 0xB4, 0x4C), 1.9);
                let shown = ui.fit_text(name, w - 96.0, 14.5, false);
                ui.text_left(&shown, 50.0, rr.cy(), 14.5, st.text, false);
                ui.icon(Icon::ChevronRight, w - 22.0, rr.cy(), 15.0, st.faint, 1.8);
                ui.fill_rect(Rect::new(50.0, rr.bottom() - 0.5, w - 50.0, 0.5), st.line);
                if resp.clicked {
                    nav = Some(path.clone());
                }
            }
            if n_dirs > 0 && n_files > 0 {
                let sy = y0 + n_dirs as f32 * row_d;
                ui.fill_rect(Rect::new(0.0, sy, w, 6.0), st.panel);
            }
            for (i, f) in files.iter().enumerate() {
                let ry = y0 + n_dirs as f32 * row_d + i as f32 * row_f;
                if ry + row_f < list.y || ry > list.bottom() {
                    continue;
                }
                let rr = Rect::new(0.0, ry, w, row_f);
                let is_imp = imported_paths.contains(&norm_path(&f.path));
                let resp = ui.hit(wid("imp_dfile", i as i64), rr);
                if resp.down && !is_imp {
                    ui.fill_rect(rr, st.press);
                }
                let on = !is_imp && imp.dir_sel.contains(&f.path);
                let mark_col = if on { ACCENT } else { Color::rgb(64, 172, 104) };
                super::check_mark(ui, 26.0, rr.cy(), on || is_imp, mark_col);
                if is_imp {
                    ui.text_right("已导入", w - 12.0, rr.y + 20.0, 11.5, Color::rgb(64, 172, 104), false);
                }
                let name_w = if is_imp { w - 140.0 } else { w - 86.0 };
                let shown = ui.fit_text(&f.name(), name_w, 14.5, false);
                ui.text_left(&shown, 50.0, rr.y + 20.0, 14.5, st.text, false);
                ui.text_left(&human_size(f.size), 50.0, rr.y + 41.0, 12.0, st.dim, false);
                ui.fill_rect(Rect::new(50.0, rr.bottom() - 0.5, w - 50.0, 0.5), st.line);
                // 详情位置条跳转定位：蓝框标出这本书
                if imp.highlight.as_ref().is_some_and(|p| p == &f.path) {
                    let br = Rect::new(6.0, rr.y + 3.0, w - 12.0, row_f - 6.0);
                    ui.fill_round_rect(br, 4.0, Color::rgba(101, 167, 255, 28));
                    ui.stroke_round_rect(br, 4.0, 2.0, ACCENT);
                }
                if resp.clicked && !is_imp {
                    if on {
                        imp.dir_sel.remove(&f.path);
                    } else {
                        imp.dir_sel.insert(f.path.clone());
                    }
                }
            }
            ui.pop_clip();
            if let Some(p) = nav {
                imp.navigate(p);
                self.view_scroll = 0.0;
            }
            // 底栏：导入所选文件 / 导入整个文件夹
            ui.fill_rect(bar, st.panel);
            ui.fill_rect(Rect::new(0.0, bar.y, w, 0.5), st.line);
            let cnt = imp.dir_sel.len();
            let bw = ((w - 44.0) * 0.5).max(110.0);
            let b1 = Rect::new(16.0, bar.y + 9.0, bw, 40.0);
            let b2 = Rect::new(w - 16.0 - bw, bar.y + 9.0, bw, 40.0);
            let lab1 = if cnt > 0 { format!("导入文件（{cnt}）") } else { "导入文件".to_string() };
            if ui.button(wid("imp_go_files", 0), b1, &lab1, if cnt > 0 { ACCENT } else { Color::rgb(190, 194, 200) }, Color::white(), 14.0, 8.0) && cnt > 0 && !imp.importing {
                let mut v: Vec<PathBuf> = imp
                    .dir_sel
                    .iter()
                    .filter(|p| !imported_paths.contains(&norm_path(p)))
                    .cloned()
                    .collect();
                v.sort();
                if !v.is_empty() {
                    start_files = Some(v);
                }
            }
            if ui.button(wid("imp_go_dir", 0), b2, "导入整个文件夹", ACCENT, Color::white(), 13.5, 8.0) && !imp.importing && !imp.dir.as_os_str().is_empty() {
                start_dir = Some((imp.dir.clone(), imp.group.clone()));
            }
        }

        // ---- 收尾
        if pick_desktop {
            #[cfg(not(target_os = "android"))]
            {
                if let Some(paths) = rfd::FileDialog::new().add_filter("EPUB", &["epub"]).pick_files() {
                    let paths: Vec<PathBuf> = paths
                        .into_iter()
                        .filter(|p| !imported_paths.contains(&norm_path(p)))
                        .collect();
                    if !paths.is_empty() {
                        imp.start_import_files(paths);
                    } else {
                        self.toast("所选文件都已导入");
                    }
                }
            }
        }
        if refresh_ui {
            if imp.tab == 0 {
                imp.rescan();
            } else {
                let d = imp.dir.clone();
                imp.navigate(d);
                self.view_scroll = 0.0;
            }
        }
        if let Some(v) = start_files {
            imp.start_import_files(v);
        }
        if let Some((d, g)) = start_dir {
            imp.start_import_dir(d, g);
        }
        if close_to_shelf {
            // 导入完成时后台线程已经带回最新书库并写进 self.lib；返回主书架只切视图，
            // 不再在 UI 线程同步 Library::scan()（逐本开 ZIP/OPF/TOC 会卡数百毫秒）。
            // 后台导入仍在跑时保留 ImportMsg 让它继续 poll，完成后自动更新书库，不丢结果。
            if imp.importing || imp.scanning {
                self.import = Some(imp);
            } else {
                self.import = None;
            }
            self.view = View::Shelf;
            self.view_scroll = 0.0;
            // 从书籍详情跳到导入页再返回：清掉之前书架的选择与操作顶栏状态，
            // 回到主书架就是普通书架，不残留蓝色操作栏 / 勾选徽标。
            self.shelf_edit = false;
            self.shelf_sel.clear();
            self.shelf_folder_sel = None;
            self.folder_edit = false;
            self.shelf_press = None;
            self.shelf_drag = None;
            self.drag_slots.clear();
            self.shelf_lp_done = false;
            self.shelf_tap_guard = self.time + 0.25;
            self.redraw();
            return;
        }
        self.import = Some(imp);
    }
}