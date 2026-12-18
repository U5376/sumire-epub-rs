        let mut act: Option<BarAct> = None;

        // 设置面板展开时压暗整屏并拦截点击，禁止误触下方正文。
        let mut mask_close = false;
        if self.show_panel {
            egui::Area::new(egui::Id::unique("panel_mask"))
                .order(egui::Order::Foreground)
                .fixed_pos(base.min)
                .show(ctx, |ui| {
                    let (r, resp) = ui.allocate_exact_size(base.size(), Sense::click());
                    ui.painter()
                        .rect_filled(r, 0.0, Color32::from_black_alpha(170));
                    if resp.clicked() {
                        mask_close = true;
                    }
                });
        }

        // 顶部栏：返回书架 + 书名 · 章节 + 置顶 + 搜索（置顶紧贴搜索左侧）。
        let y_top = base.top() - (1.0 - t) * top_h;
        egui::Area::new(egui::Id::unique("reader_top_bar"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(base.left(), y_top))
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(base.width(), top_h), Sense::hover());
                let p = ui.painter().clone();
                p.rect_filled(rect, 0.0, bar);
                let back = Rect::from_min_size(rect.min, vec2(50.0, top_h));
                let br = ui.interact(back, ui.scope_id().with("bar_back"), Sense::click());
                if br.hovered() {
                    p.rect_filled(back, 0.0, hover);
                }
                let bc = back.center();
                let st = egui::Stroke::new(1.7, fg);
                p.line_segment([pos2(bc.x + 5.0, bc.y - 6.5), pos2(bc.x - 1.5, bc.y)], st);
                p.line_segment([pos2(bc.x - 1.5, bc.y), pos2(bc.x + 5.0, bc.y + 6.5)], st);
                if br.clicked() {
                    act = Some(BarAct::Back);
                }
                let search = Rect::from_min_size(
                    pos2(rect.right() - 50.0, rect.top()),
                    vec2(50.0, top_h),
                );
                let pin_r = Rect::from_min_size(
                    pos2(rect.right() - 100.0, rect.top()),
                    vec2(50.0, top_h),
                );
                let sr = ui.interact(search, ui.scope_id().with("bar_search"), Sense::click());
                if sr.hovered() {
                    p.rect_filled(search, 0.0, hover);
                }
                bar_icon(&p, 2, search.center(), fg);
                if sr.clicked() {
                    act = Some(BarAct::Search);
                }
                let pr = ui.interact(pin_r, ui.scope_id().with("bar_pin"), Sense::click());
                if pr.hovered() {
                    p.rect_filled(pin_r, 0.0, hover);
                }
                bar_icon(&p, 3, pin_r.center(), if pinned { accent } else { fg });
                if pr.clicked() {
                    act = Some(BarAct::Pin);
                }
                let room = (rect.width() - 100.0 - 60.0).max(40.0);
                let max_chars = (room / 12.5) as usize;
                p.text(
                    pos2(rect.left() + 54.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    &truncate_chars(&title, max_chars.max(4)),
                    egui::FontId::proportional(13.0),
                    fg,
                );
            });

        // 底部：设置面板（直接切页）+ 进度条行 + 工具栏图标行。
        let total_h = base_h + panel_h * panel_t;
        let y_bot = base.bottom() - total_h + (1.0 - t) * base_h;
        egui::Area::new(egui::Id::unique("reader_bottom_bar"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(base.left(), y_bot))
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(base.width(), total_h), Sense::hover());
                let p = ui.painter().clone();
                p.rect_filled(rect, 0.0, bar);
                let prog_top = rect.top() + panel_h * panel_t;
                // —— 设置面板：两页横向切换，支持跟手拖动 ——
                if panel_t > 0.001 {
                    let top = rect.top();
                    let clip = Rect::from_min_max(
                        rect.min,
                        pos2(rect.right(), rect.top() + panel_h * panel_t),
                    );
                    let cp = p.with_clip_rect(clip.intersect(rect));
                    let drag_area =
                        Rect::from_min_max(pos2(rect.left(), top), pos2(rect.right(), top + panel_h));
                    let dr = ui.interact(
                        drag_area,
                        ui.scope_id().with("panel_drag"),
                        Sense::click_and_drag(),
                    );
                    let mut shift = 0.0f32;
                    if dr.dragged() {
                        if self.panel_drag.is_none() {
                            if let Some(p0) = dr.interact_pointer_pos() {
                                self.panel_drag = Some((p0.x, 0.0));
                            }
                        }
                        if let (Some((sx, _)), Some(p0)) =
                            (self.panel_drag, dr.interact_pointer_pos())
                        {
                            self.panel_drag = Some((sx, p0.x - sx));
                        }
                        shift = self.panel_drag.map(|(_, d)| d).unwrap_or(0.0);
                        ctx.request_repaint();
                    } else if dr.drag_stopped() {
                        if let Some((_, d)) = self.panel_drag.take() {
                            let w = rect.width().max(1.0);
                            if d <= -w * 0.18 && page == 0 {
                                act = Some(BarAct::Page(1));
                            } else if d >= w * 0.18 && page == 1 {
                                act = Some(BarAct::Page(0));
                            }
                        }
                    }
                    shift = shift.clamp(-rect.width(), rect.width());
                    if let Some(a) = self.draw_panel_page(ui, &cp, rect, shift, page, c) {
                        act = Some(a);
                    }
                    if shift.abs() > 0.5 {
                        let (np, off) = if page == 0 {
                            (1usize, shift + rect.width())
                        } else {
                            (0usize, shift - rect.width())
                        };
                        if let Some(a) = self.draw_panel_page(ui, &cp, rect, off, np, c) {
                            act = Some(a);
                        }
                    }
                    // 底部圆点分页指示器。
                    let dy = top + panel_content + dots_h * 0.5;
                    let cx = rect.center().x;
                    for i in 0..2usize {
                        let x = cx + (i as f32 - 0.5) * 18.0;
                        let on = page == i;
                        cp.circle_filled(
                            pos2(x, dy),
                            if on { 4.0 } else { 3.0 },
                            if on { accent } else { faint },
                        );
                        let resp = ui.interact(
                            Rect::from_center_size(pos2(x, dy), vec2(22.0, 22.0)),
                            ui.scope_id().with(("p_dot", i)),
                            Sense::click(),
                        );
                        if resp.clicked() {
                            act = Some(BarAct::Page(i));
                        }
                    }
                }
                // 进度条行：章节名 + 上一章/下一章 + 全书进度。
                let room = (rect.width() - 32.0).max(60.0);
                p.text(
                    pos2(rect.left() + 16.0, prog_top + 14.0),
                    egui::Align2::LEFT_CENTER,
                    &truncate_chars(&chap_label, (room / 12.0) as usize),
                    egui::FontId::proportional(13.0),
                    fg,
                );
                let cy = prog_top + 38.0;
                let arrow = 34.0;
                let prev_r = Rect::from_center_size(
                    pos2(rect.left() + 10.0 + arrow * 0.5, cy),
                    vec2(arrow, 28.0),
                );
                let next_r = Rect::from_center_size(
                    pos2(rect.right() - 10.0 - arrow * 0.5, cy),
                    vec2(arrow, 28.0),
                );
                let track = Rect::from_min_max(
                    pos2(prev_r.right() + 8.0, cy - 1.5),
                    pos2(next_r.left() - 8.0, cy + 1.5),
                );
                let pr = ui.interact(prev_r, ui.scope_id().with("bar_ch_prev"), Sense::click());
                if pr.hovered() {
                    p.rect_filled(prev_r, 3.0, hover);
                }
                let cc = prev_r.center();
                p.add(egui::Shape::convex_polygon(
                    vec![
                        pos2(cc.x + 3.5, cc.y - 6.0),
                        pos2(cc.x + 3.5, cc.y + 6.0),
                        pos2(cc.x - 3.5, cc.y),
                    ],
                    dim,
                    egui::Stroke::NONE,
                ));
                if pr.clicked() {
                    act = Some(BarAct::ChPrev);
                }
                let nr = ui.interact(next_r, ui.scope_id().with("bar_ch_next"), Sense::click());
                if nr.hovered() {
                    p.rect_filled(next_r, 3.0, hover);
                }
                let cc = next_r.center();
                p.add(egui::Shape::convex_polygon(
                    vec![
                        pos2(cc.x - 3.5, cc.y - 6.0),
                        pos2(cc.x - 3.5, cc.y + 6.0),
                        pos2(cc.x + 3.5, cc.y),
                    ],
                    dim,
                    egui::Stroke::NONE,
                ));
                if nr.clicked() {
                    act = Some(BarAct::ChNext);
                }
                p.rect_filled(track, 1.5, faint);
                let fill_x = track.left() + track.width() * percent.clamp(0.0, 1.0);
                p.rect_filled(Rect::from_min_max(track.min, pos2(fill_x, track.max.y)), 1.5, fg);
                p.circle_filled(pos2(fill_x, cy), 6.0, fg);
                let sr = ui.interact(
                    Rect::from_min_max(
                        pos2(track.left() - 10.0, cy - 13.0),
                        pos2(track.right() + 10.0, cy + 13.0),
                    ),
                    ui.scope_id().with("bar_seek"),
                    Sense::click_and_drag(),
                );
                let mut seek_preview: Option<(String, usize, f32)> = None;
                if sr.dragged() || sr.clicked() {
                    if let Some(pos) = sr.interact_pointer_pos() {
                        let f = ((pos.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
                        if let Some(r) = self.reader.as_mut() {
                            seek_preview = r.peek_percent(f).map(|(tt, pg)| (tt, pg, f));
                        }
                        act = Some(BarAct::Seek(f));
                    }
                }
                // 拖动进度条时，在进度条上方弹出「章节名 + 具体页码」。
                if let Some((tt, pg, f)) = seek_preview {
                    let hx = track.left() + track.width() * f;
                    let bw = (rect.width() * 0.6).clamp(150.0, 380.0);
                    let bh = 48.0;
                    let bx = (hx - bw * 0.5).clamp(rect.left() + 6.0, rect.right() - bw - 6.0);
                    let by = cy - 20.0 - bh;
                    let pop = Rect::from_min_size(pos2(bx, by), vec2(bw, bh));
                    p.rect_filled(
                        pop,
                        7.0,
                        Color32::from_rgba_unmultiplied(24, 24, 24, a),
                    );
                    p.text(
                        pos2(pop.center().x, pop.top() + 15.0),
                        egui::Align2::CENTER_CENTER,
                        &truncate_chars(&tt, ((bw / 12.0) as usize).max(6)),
                        egui::FontId::proportional(12.5),
                        fg,
                    );
                    p.text(
                        pos2(pop.center().x, pop.top() + 33.0),
                        egui::Align2::CENTER_CENTER,
                        &format!("第 {pg} 页"),
                        egui::FontId::proportional(12.0),
                        dim,
                    );
                }
                // 工具栏：目录 / 日间·夜间主题切换 / 设置。
                let is_dark_theme = theme::get(cur_theme).dark;
                let names = [
                    "目录",
                    if is_dark_theme { "日间" } else { "夜间" },
                    "设置",
                ];
                let iw = (rect.width() / names.len() as f32).min(140.0);
                let total_w = iw * names.len() as f32;
                let x0 = rect.center().x - total_w * 0.5;
                for (i, name) in names.iter().enumerate() {
                    let r = Rect::from_min_size(
                        pos2(x0 + iw * i as f32, prog_top + row_prog),
                        vec2(iw, row_tool),
                    );
                    let resp = ui.interact(r, ui.scope_id().with(("bar_btn", i)), Sense::click());
                    if resp.hovered() {
                        p.rect_filled(r.shrink2(vec2(8.0, 6.0)), 6.0, hover);
                    }
                    let on = match i {
                        1 => is_dark_theme,
                        2 => self.show_panel,
                        _ => false,
                    };
                    let col = if on { accent } else { fg };
                    let kind = match i {
                        0 => 0,
                        1 => {
                            if is_dark_theme {
                                5
                            } else {
                                6
                            }
                        }
                        _ => 4,
                    };
                    bar_icon(&p, kind, pos2(r.center().x, r.top() + 22.0), col);
                    p.text(
                        pos2(r.center().x, r.top() + 46.0),
                        egui::Align2::CENTER_CENTER,
                        name,
                        egui::FontId::proportional(13.0),
                        if on { accent } else { dim },
                    );
                    if resp.clicked() {
                        act = Some(match i {
                            0 => BarAct::Toc,
                            1 => BarAct::Theme(if is_dark_theme { 0 } else { 1 }),
                            _ => BarAct::Panel(page),
                        });
                    }
                }
            });

        if mask_close {
            self.show_panel = false;
        }

        let now = ctx.input(|i| i.time);
        match act {
            Some(BarAct::Back) => self.begin_close(now),
            Some(BarAct::Toc) => self.sidebar = !self.sidebar,
            Some(BarAct::Search) => self.show_search = !self.show_search,
            Some(BarAct::Pin) => {
                self.settings.top = !self.settings.top;
                self.apply_top();
                self.settings.save();
            }
            Some(BarAct::Panel(i)) => {
                if self.show_panel && self.panel_page == i {
                    self.show_panel = false;
                } else {
                    self.show_panel = true;
                    self.panel_page = i;
                }
            }
            Some(BarAct::Page(i)) => self.panel_page = i,
            Some(BarAct::ChPrev) | Some(BarAct::ChNext) => {
                let next = matches!(act, Some(BarAct::ChNext));
                let mut target = None;
                if let Some(r) = self.reader.as_mut() {
                    let n = r.chapter_count();
                    let ch = r.chapter;
                    let t = if next {
                        if ch + 1 < n {
                            Some(ch + 1)
                        } else {
                            None
                        }
                    } else if ch > 0 {
                        Some(ch - 1)
                    } else {
                        None
                    };
                    if let Some(t) = t {
                        r.jump_to(t, 0);
                        target = Some(t);
                    }
                }
                if target.is_some() {
                    self.canvas_key = None;
                }
            }
            Some(BarAct::Seek(f)) => {
                if let Some(r) = self.reader.as_mut() {
                    r.jump_to_percent(f);
                }
                self.canvas_key = None;
            }
            Some(BarAct::Bright(v)) => {
                self.settings.bright = v.clamp(0.25, 1.0);
                self.settings.save();
            }
            Some(BarAct::Font(v)) => {
                self.settings.size = v.clamp(FONT_SIZE_MIN, FONT_SIZE_MAX);
                self.settings.save();
                self.apply_read_style();
            }
            Some(BarAct::Spacing(v)) => {
                self.settings.spacing = v.clamp(SPACING_MIN, SPACING_MAX);
                self.settings.save();
                self.apply_read_style();
            }
            Some(BarAct::ImgH(v)) => {
                self.settings.img_ratio = v.clamp(0.3, 1.0);
                self.settings.save();
                self.apply_read_style();
            }
            Some(BarAct::Theme(i)) => {
                self.settings.theme = i.min(theme::ALL.len() as u8 - 1);
                self.settings.save();
                self.canvas_key = None;
            }
            Some(BarAct::Anim(i)) => {
                self.settings.anim = i.min(1);
                self.settings.save();
            }
            Some(BarAct::SwipeBack) => {
                self.settings.swipe_back = !self.settings.swipe_back;
                self.settings.save();
            }
            Some(BarAct::FontPick(f)) => {
                if f != self.settings.font {
                    self.settings.font = f;
                    self.settings.save();
                    let px = self.settings.size * (96.0 / 72.0);
                    let fam = if self.settings.font.is_empty() {
                        None
                    } else {
                        Some(self.settings.font.as_str())
                    };
                    let fonts = crate::render::glyph::load(self.font_db.clone(), px, fam, fam);
                    if let (Some(fs), Some(r)) = (fonts, self.renderer.as_mut()) {
                        r.set_fonts(fs);
                    }
                    let pref = if self.settings.font.is_empty() {
                        None
                    } else {
                        Some(self.settings.font.clone())
                    };
                    install_fonts(ctx, &self.font_db, pref.as_deref());
                    if let Some(renderer) = &mut self.renderer {
                        let styles = renderer.build_styles(self.settings.size, self.settings.spacing);
                        if let Some(r) = &mut self.reader {
                            r.styles = styles;
                            r.img_ratio = self.settings.img_ratio;
                            r.spacing = self.settings.spacing;
                            r.zone = self.settings.zone;
                            r.pages_sig = None;
                            r.relayout(None);
                        }
                    }
                    self.canvas_key = None;
                }
            }
            None => {}
        }