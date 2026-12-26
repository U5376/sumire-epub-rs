//! 内置 CPU UI 绘制内核：矩形 / 圆角 / SDF / 文字 / 图标 / 图片 blit。
//!
//! 所有坐标参数都是 UI 点，内部乘 `self.scale` 落到物理像素；裁切统一使用
//! 物理像素开区间 `clip = (x0, y0, x1, y1)`。帧缓冲是预乘 RGBA8888 且整屏
//! 不透明（每帧先铺底），合成公式按预乘口径直接做。

use super::{Color, Icon, Pic, Rect, Ui};

#[inline]
fn premul_cov(c: [u8; 4], cov: f32) -> [u8; 4] {
    let k = cov.clamp(0.0, 1.0);
    [
        (c[0] as f32 * k) as u8,
        (c[1] as f32 * k) as u8,
        (c[2] as f32 * k) as u8,
        (c[3] as f32 * k) as u8,
    ]
}

#[inline]
fn blend_px(dst: &mut [u8], c: [u8; 4]) {
    let a = c[3] as u32;
    if a == 0 {
        return;
    }
    if a >= 255 {
        dst[0] = c[0];
        dst[1] = c[1];
        dst[2] = c[2];
        dst[3] = 255;
        return;
    }
    let inv = 255 - a;
    dst[0] = (c[0] as u32 + (dst[0] as u32 * inv + 127) / 255).min(255) as u8;
    dst[1] = (c[1] as u32 + (dst[1] as u32 * inv + 127) / 255).min(255) as u8;
    dst[2] = (c[2] as u32 + (dst[2] as u32 * inv + 127) / 255).min(255) as u8;
    dst[3] = (a + (dst[3] as u32 * inv + 127) / 255).min(255) as u8;
}

fn raw_fill(data: &mut [u8], stride: usize, x0: i32, y0: i32, x1: i32, y1: i32, c: [u8; 4]) {
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    if c[3] >= 255 {
        for y in y0..y1 {
            let a = y as usize * stride + x0 as usize * 4;
            let b = y as usize * stride + x1 as usize * 4;
            for px in data[a..b].chunks_exact_mut(4) {
                px.copy_from_slice(&c);
            }
        }
    } else if c[3] > 0 {
        for y in y0..y1 {
            let a = y as usize * stride + x0 as usize * 4;
            let b = y as usize * stride + x1 as usize * 4;
            for px in data[a..b].chunks_exact_mut(4) {
                blend_px(px, c);
            }
        }
    }
}

/// 圆角矩形有符号距离（物理像素，负为内部）。
#[inline]
fn rrect_sdf(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32, rad: f32) -> f32 {
    let cx = (x0 + x1) * 0.5;
    let cy = (y0 + y1) * 0.5;
    let hw = (x1 - x0) * 0.5;
    let hh = (y1 - y0) * 0.5;
    let qx = (px - cx).abs() - (hw - rad).max(0.0);
    let qy = (py - cy).abs() - (hh - rad).max(0.0);
    let ax = qx.max(0.0);
    let ay = qy.max(0.0);
    (ax * ax + ay * ay).sqrt() + qx.max(qy).min(0.0) - rad
}

#[inline]
fn dist_seg(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let wx = px - ax;
    let wy = py - ay;
    let l2 = vx * vx + vy * vy;
    let t = if l2 > 1e-8 { ((wx * vx + wy * vy) / l2).clamp(0.0, 1.0) } else { 0.0 };
    let dx = wx - vx * t;
    let dy = wy - vy * t;
    (dx * dx + dy * dy).sqrt()
}

impl<'a> Ui<'a> {
    #[inline]
    pub fn px(&self, v: f32) -> f32 {
        v * self.scale
    }

    /// UI 矩形 → 物理像素开区间（四舍五入对齐）。
    pub fn phys_rect(&self, r: Rect) -> (i32, i32, i32, i32) {
        let s = self.scale;
        (
            (r.x * s).round() as i32,
            (r.y * s).round() as i32,
            (r.right() * s).round() as i32,
            (r.bottom() * s).round() as i32,
        )
    }

    fn clip_to(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> Option<(i32, i32, i32, i32)> {
        let (sw, sh) = self.surface.size();
        let a = x0.max(self.clip.0).max(0);
        let b = y0.max(self.clip.1).max(0);
        let c = x1.min(self.clip.2).min(sw as i32);
        let d = y1.min(self.clip.3).min(sh as i32);
        if c <= a || d <= b {
            None
        } else {
            Some((a, b, c, d))
        }
    }

    pub fn fill_rect(&mut self, r: Rect, color: Color) {
        if color.a() == 0 || r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let p = self.phys_rect(r);
        let Some((x0, y0, x1, y1)) = self.clip_to(p.0, p.1, p.2, p.3) else {
            return;
        };
        let sw = self.surface.width() as usize;
        let stride = sw * 4;
        let data = self.surface.pixels_mut();
        raw_fill(data, stride, x0, y0, x1, y1, color.premul());
    }

    /// 直接按物理像素填矩形（供翻页等 1:1 动画路径用）。
    pub fn fill_rect_px(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: Color) {
        if color.a() == 0 {
            return;
        }
        let Some((a, b, c, d)) = self.clip_to(x0, y0, x1, y1) else {
            return;
        };
        let sw = self.surface.width() as usize;
        let stride = sw * 4;
        let data = self.surface.pixels_mut();
        raw_fill(data, stride, a, b, c, d, color.premul());
    }

    pub fn fill_round_rect(&mut self, r: Rect, radius: f32, color: Color) {
        if color.a() == 0 || r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let s = self.scale;
        let (rx0, ry0, rx1, ry1) = (
            r.x * s,
            r.y * s,
            r.right() * s,
            r.bottom() * s,
        );
        let rad = (radius * s)
            .min((rx1 - rx0) * 0.5)
            .min((ry1 - ry0) * 0.5)
            .max(0.0);
        if rad < 0.75 {
            self.fill_rect(r, color);
            return;
        }
        let Some((cx0, cy0, cx1, cy1)) =
            self.clip_to(rx0.floor() as i32, ry0.floor() as i32, rx1.ceil() as i32, ry1.ceil() as i32)
        else {
            return;
        };
        let pc = color.premul();
        let sw = self.surface.width() as usize;
        let stride = sw * 4;
        let data = self.surface.pixels_mut();
        // 圆角之外、上下直边中段能 100% 覆盖的列区间（左右圆角帽仍逐像素按 SDF 覆盖率合成）。
        let inner_x0 = rx0 + rad;
        let inner_x1 = rx1 - rad;
        for py in cy0..cy1 {
            let cy = py as f32 + 0.5;
            if cy <= ry0 - 0.5 || cy >= ry1 + 0.5 {
                continue;
            }
            let row = py as usize * stride;
            let (lx, rx) = rrect_row_span(cy, rx0, ry0, rx1, ry1, rad);
            let p0 = ((lx.floor() as i32) - 1).max(cx0);
            let p1 = ((rx.ceil() as i32) + 1).min(cx1);
            if p1 <= p0 {
                continue;
            }
            // 上下边界行（中心在 y 方向没有完全进入矩形）：整行逐像素 SDF 覆盖率，
            // 否则上下直边会被整像素涂满，出现硬边和缩放锯齿。
            let y_full = cy >= ry0 + 0.5 && cy <= ry1 - 0.5;
            let full0 = (inner_x0.ceil() as i32).max(p0);
            let full1 = (inner_x1.floor() as i32).min(p1);
            if !y_full || full1 <= full0 {
                for px in p0..p1 {
                    let cov = (0.5 - rrect_sdf(px as f32 + 0.5, cy, rx0, ry0, rx1, ry1, rad)).clamp(0.0, 1.0);
                    if cov > 0.002 {
                        let o = row + px as usize * 4;
                        blend_px(&mut data[o..o + 4], premul_cov(pc, cov));
                    }
                }
                continue;
            }
            // 中间直边段：完全覆盖，整段直接拷贝 / 混合。
            let a = row + full0 as usize * 4;
            let b = row + full1 as usize * 4;
            if pc[3] >= 255 {
                for px in data[a..b].chunks_exact_mut(4) {
                    px.copy_from_slice(&pc);
                }
            } else {
                for px in data[a..b].chunks_exact_mut(4) {
                    blend_px(px, pc);
                }
            }
            // 左右两侧（圆角帽 + 直边 AA）：按 SDF 覆盖率逐像素合成，每个像素只混一次。
            for px in p0..full0 {
                let cov = (0.5 - rrect_sdf(px as f32 + 0.5, cy, rx0, ry0, rx1, ry1, rad)).clamp(0.0, 1.0);
                if cov > 0.002 {
                    let o = row + px as usize * 4;
                    blend_px(&mut data[o..o + 4], premul_cov(pc, cov));
                }
            }
            for px in full1..p1 {
                let cov = (0.5 - rrect_sdf(px as f32 + 0.5, cy, rx0, ry0, rx1, ry1, rad)).clamp(0.0, 1.0);
                if cov > 0.002 {
                    let o = row + px as usize * 4;
                    blend_px(&mut data[o..o + 4], premul_cov(pc, cov));
                }
            }
        }
    }

    pub fn stroke_round_rect(&mut self, r: Rect, radius: f32, width: f32, color: Color) {
        let sw = (width * self.scale).max(1.0);
        let pad = 1.5;
        let s = self.scale;
        let (rx0, ry0, rx1, ry1) = (r.x * s, r.y * s, r.right() * s, r.bottom() * s);
        let rad = (radius * s).min((rx1 - rx0) * 0.5).min((ry1 - ry0) * 0.5).max(0.0);
        let bbox = Rect::new(
            r.x - pad,
            r.y - pad,
            r.w + pad * 2.0,
            r.h + pad * 2.0,
        );
        self.fill_sdf(bbox, color, |px, py| {
            let d = rrect_sdf(px, py, rx0, ry0, rx1, ry1, rad);
            d.abs() - sw * 0.5
        });
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, color: Color) {
        if r <= 0.0 {
            return;
        }
        let s = self.scale;
        let pcx = cx * s;
        let pcy = cy * s;
        let pr = r * s;
        let bbox = Rect::new(cx - r - 1.0, cy - r - 1.0, r * 2.0 + 2.0, r * 2.0 + 2.0);
        self.fill_sdf(bbox, color, |px, py| {
            ((px - pcx).powi(2) + (py - pcy).powi(2)).sqrt() - pr
        });
    }

    pub fn stroke_circle(&mut self, cx: f32, cy: f32, r: f32, width: f32, color: Color) {
        let s = self.scale;
        let pcx = cx * s;
        let pcy = cy * s;
        let pr = r * s;
        let w = (width * s).max(1.0);
        let pad = width + 1.5;
        let bbox = Rect::new(cx - r - pad, cy - r - pad, (r + pad) * 2.0, (r + pad) * 2.0);
        self.fill_sdf(bbox, color, |px, py| {
            (((px - pcx).powi(2) + (py - pcy).powi(2)).sqrt() - pr).abs() - w * 0.5
        });
    }

    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: Color) {
        let s = self.scale;
        let (ax, ay, bx, by) = (x0 * s, y0 * s, x1 * s, y1 * s);
        let hw = (width * s).max(1.0) * 0.5;
        let pad = width + 1.5;
        let bbox = Rect::new(
            x0.min(x1) - pad,
            y0.min(y1) - pad,
            (x1 - x0).abs() + pad * 2.0,
            (y1 - y0).abs() + pad * 2.0,
        );
        self.fill_sdf(bbox, color, |px, py| dist_seg(px, py, ax, ay, bx, by) - hw);
    }

    pub fn polyline(&mut self, pts: &[(f32, f32)], width: f32, color: Color) {
        for w in pts.windows(2) {
            self.line(w[0].0, w[0].1, w[1].0, w[1].1, width, color);
        }
    }

    /// 2x2 超采样的多边形填充（凹多边形也可）。
    pub fn fill_poly(&mut self, pts: &[(f32, f32)], color: Color) {
        if pts.len() < 3 || color.a() == 0 {
            return;
        }
        let s = self.scale;
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in pts {
            x0 = x0.min(x * s);
            y0 = y0.min(y * s);
            x1 = x1.max(x * s);
            y1 = y1.max(y * s);
        }
        let Some((cx0, cy0, cx1, cy1)) =
            self.clip_to(x0.floor() as i32, y0.floor() as i32, x1.ceil() as i32, y1.ceil() as i32)
        else {
            return;
        };
        let pc = color.premul();
        let sw = self.surface.width() as usize;
        let stride = sw * 4;
        let data = self.surface.pixels_mut();
        let n = pts.len();
        // 物理坐标
        let p: Vec<(f32, f32)> = pts.iter().map(|&(x, y)| (x * s, y * s)).collect();
        for py in cy0..cy1 {
            for px in cx0..cx1 {
                let mut hits = 0u32;
                for sy in 0..2 {
                    for sx in 0..2 {
                        let tx = px as f32 + 0.25 + sx as f32 * 0.5;
                        let ty = py as f32 + 0.25 + sy as f32 * 0.5;
                        let mut inside = false;
                        let mut j = n - 1;
                        for i in 0..n {
                            let (xi, yi) = p[i];
                            let (xj, yj) = p[j];
                            if ((yi > ty) != (yj > ty))
                                && (tx < (xj - xi) * (ty - yi) / (yj - yi) + xi)
                            {
                                inside = !inside;
                            }
                            j = i;
                        }
                        if inside {
                            hits += 1;
                        }
                    }
                }
                if hits > 0 {
                    let o = py as usize * stride + px as usize * 4;
                    blend_px(&mut data[o..o + 4], premul_cov(pc, hits as f32 / 4.0));
                }
            }
        }
    }

    /// 通用 SDF 填充：`f(px, py)` 返回物理像素坐标下的有符号距离（负为内部）。
    pub fn fill_sdf(&mut self, bbox: Rect, color: Color, f: impl Fn(f32, f32) -> f32) {
        if color.a() == 0 {
            return;
        }
        let p = self.phys_rect(bbox);
        let Some((x0, y0, x1, y1)) = self.clip_to(p.0, p.1, p.2, p.3) else {
            return;
        };
        let pc = color.premul();
        let sw = self.surface.width() as usize;
        let stride = sw * 4;
        let data = self.surface.pixels_mut();
        for py in y0..y1 {
            let cy = py as f32 + 0.5;
            let row = py as usize * stride;
            for px in x0..x1 {
                let d = f(px as f32 + 0.5, cy);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.002 {
                    let o = row + px as usize * 4;
                    blend_px(&mut data[o..o + 4], premul_cov(pc, cov));
                }
            }
        }
    }

    /// 竖向渐变矩形（翻页纸背 / 阴影用）。
    pub fn vgrad(&mut self, r: Rect, top: Color, bottom: Color) {
        let p = self.phys_rect(r);
        let Some((x0, y0, x1, y1)) = self.clip_to(p.0, p.1, p.2, p.3) else {
            return;
        };
        let (tt, bb) = (r.y * self.scale, r.bottom() * self.scale);
        let span = (bb - tt).max(1.0);
        let sw = self.surface.width() as usize;
        let stride = sw * 4;
        let data = self.surface.pixels_mut();
        for py in y0..y1 {
            let t = (((py as f32 + 0.5) - tt) / span).clamp(0.0, 1.0);
            let c = top.mix(bottom, t).premul();
            let a = py as usize * stride + x0 as usize * 4;
            let b = py as usize * stride + x1 as usize * 4;
            if c[3] >= 255 {
                for px in data[a..b].chunks_exact_mut(4) {
                    px.copy_from_slice(&c);
                }
            } else {
                for px in data[a..b].chunks_exact_mut(4) {
                    blend_px(px, c);
                }
            }
        }
    }

    /// 横向渐变矩形（左右阴影）。
    pub fn hgrad(&mut self, r: Rect, left: Color, right: Color) {
        let p = self.phys_rect(r);
        let Some((x0, y0, x1, y1)) = self.clip_to(p.0, p.1, p.2, p.3) else {
            return;
        };
        let (ll, rr) = (r.x * self.scale, r.right() * self.scale);
        let span = (rr - ll).max(1.0);
        let sw = self.surface.width() as usize;
        let stride = sw * 4;
        let data = self.surface.pixels_mut();
        for px in x0..x1 {
            let t = (((px as f32 + 0.5) - ll) / span).clamp(0.0, 1.0);
            let c = left.mix(right, t).premul();
            if c[3] == 0 {
                continue;
            }
            for py in y0..y1 {
                let o = py as usize * stride + px as usize * 4;
                blend_px(&mut data[o..o + 4], c);
            }
        }
    }

    // ---------------- 文字 ----------------

    #[inline]
    fn phys_font(&self, px: f32) -> f32 {
        ((px * self.scale) * 2.0).round().max(2.0) * 0.5
    }

    pub fn ascent(&self, px: f32) -> f32 {
        self.fonts.ascent_at(self.phys_font(px)) / self.scale
    }

    pub fn descent(&self, px: f32) -> f32 {
        self.fonts.descent_at(self.phys_font(px)) / self.scale
    }

    pub fn text_w(&self, s: &str, px: f32, bold: bool) -> f32 {
        let _ = bold;
        let ph = self.phys_font(px);
        let mut w = 0.0f32;
        for ch in s.chars() {
            if ch == '\n' {
                continue;
            }
            w += self.fonts.advance_at(ph, ch);
        }
        w / self.scale
    }

    /// 以 `x` 为左边、`baseline` 为基线画一行字，返回行宽。
    pub fn text_baseline(
        &mut self,
        s: &str,
        x: f32,
        baseline: f32,
        px: f32,
        color: Color,
        bold: bool,
    ) -> f32 {
        self.text_baseline_a(s, x, baseline, px, color, bold, 1.0)
    }

    pub fn text_baseline_a(
        &mut self,
        s: &str,
        x: f32,
        baseline: f32,
        px: f32,
        color: Color,
        bold: bool,
        alpha: f32,
    ) -> f32 {
        if color.a() == 0 || alpha <= 0.001 || s.is_empty() {
            return 0.0;
        }
        let fonts = self.fonts;
        let scale = self.scale;
        let ph = self.phys_font(px);
        let clip = self.clip;
        let sw = self.surface.width() as usize;
        let sh = self.surface.height() as usize;
        let stride = sw * 4;
        let base_py = (baseline * scale).round() as i32;
        let mut pen = x * scale;
        let start = pen;
        let ca = (color.a() as f32 * alpha.clamp(0.0, 1.0)) as u32;
        if ca == 0 {
            return 0.0;
        }
        let (cr, cg, cb) = (
            color.r() as u32 * ca / 255,
            color.g() as u32 * ca / 255,
            color.b() as u32 * ca / 255,
        );
        let data = self.surface.pixels_mut();
        for ch in s.chars() {
            if ch == '\n' {
                continue;
            }
            let adv = fonts.advance_at(ph, ch);
            if ch == ' ' || ch == '\u{3000}' {
                pen += adv;
                continue;
            }
            let xi = pen.floor() as i32;
            let frac = pen - xi as f32;
            let sub = ((frac * 4.0).round() as i32).clamp(0, 3) as u8;
            if let Some(mask) = fonts.mask_at(ph, ch, bold, false, sub) {
                let dx = xi + mask.ox;
                let dy = base_py + mask.oy;
                let x0 = dx.max(clip.0).max(0);
                let y0 = dy.max(clip.1).max(0);
                let x1 = (dx + mask.w as i32).min(clip.2).min(sw as i32);
                let y1 = (dy + mask.h as i32).min(clip.3).min(sh as i32);
                if x1 > x0 && y1 > y0 {
                    let mw = mask.w as usize;
                    let cov = &mask.cov;
                    let ox = (x0 - dx) as usize;
                    let oy = (y0 - dy) as usize;
                    let cwid = (x1 - x0) as usize;
                    for row in 0..(y1 - y0) as usize {
                        let csrc = &cov[(oy + row) * mw + ox..][..cwid];
                        let drow = (y0 as usize + row) * stride + x0 as usize * 4;
                        for (cov_px, dst) in csrc.iter().zip(data[drow..drow + cwid * 4].chunks_exact_mut(4))
                        {
                            let a = *cov_px as u32;
                            if a == 0 {
                                continue;
                            }
                            if a >= 255 {
                                // 覆盖率为 100% 的字形内部也要乘文字 alpha 混合到目标像素：
                                // 之前直接写入预乘后的暗色 RGB，淡出时笔画内部变成硬暗块 / 残影像素。
                                if ca >= 255 {
                                    dst[0] = cr as u8;
                                    dst[1] = cg as u8;
                                    dst[2] = cb as u8;
                                } else {
                                    let inv = 255 - ca;
                                    dst[0] = (cr + (dst[0] as u32 * inv + 127) / 255).min(255) as u8;
                                    dst[1] = (cg + (dst[1] as u32 * inv + 127) / 255).min(255) as u8;
                                    dst[2] = (cb + (dst[2] as u32 * inv + 127) / 255).min(255) as u8;
                                }
                                dst[3] = 255;
                                continue;
                            }
                            let pa = a * ca / 255;
                            let inv = 255 - pa;
                            dst[0] = ((cr * a / 255) as u32 + (dst[0] as u32 * inv + 127) / 255).min(255) as u8;
                            dst[1] = ((cg * a / 255) as u32 + (dst[1] as u32 * inv + 127) / 255).min(255) as u8;
                            dst[2] = ((cb * a / 255) as u32 + (dst[2] as u32 * inv + 127) / 255).min(255) as u8;
                            dst[3] = 255;
                        }
                    }
                }
            }
            pen += adv;
        }
        (pen - start) / scale
    }

    /// 左对齐、垂直居中。
    pub fn text_left(
        &mut self,
        s: &str,
        x: f32,
        cy: f32,
        px: f32,
        color: Color,
        bold: bool,
    ) -> f32 {
        let ph = self.phys_font(px);
        let a = self.fonts.ascent_at(ph) / self.scale;
        let d = self.fonts.descent_at(ph) / self.scale;
        self.text_baseline(s, x, cy + (a + d) * 0.5, px, color, bold)
    }

    pub fn text_left_a(
        &mut self,
        s: &str,
        x: f32,
        cy: f32,
        px: f32,
        color: Color,
        bold: bool,
        alpha: f32,
    ) -> f32 {
        let ph = self.phys_font(px);
        let a = self.fonts.ascent_at(ph) / self.scale;
        let d = self.fonts.descent_at(ph) / self.scale;
        self.text_baseline_a(s, x, cy + (a + d) * 0.5, px, color, bold, alpha)
    }

    pub fn text_center(
        &mut self,
        s: &str,
        cx: f32,
        cy: f32,
        px: f32,
        color: Color,
        bold: bool,
    ) -> f32 {
        let w = self.text_w(s, px, bold);
        self.text_left(s, cx - w * 0.5, cy, px, color, bold);
        w
    }

    pub fn text_right(
        &mut self,
        s: &str,
        right: f32,
        cy: f32,
        px: f32,
        color: Color,
        bold: bool,
    ) -> f32 {
        let w = self.text_w(s, px, bold);
        self.text_left(s, right - w, cy, px, color, bold);
        w
    }

    /// 按 `max_w` 折行（中文按字断，英文尽量按空格断）。
    pub fn wrap_text(&self, s: &str, max_w: f32, px: f32, _bold: bool) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if s.is_empty() {
            return out;
        }
        let ph = self.phys_font(px);
        let sc = self.scale;
        let adv = |ch: char| self.fonts.advance_at(ph, ch) / sc;
        let mut cur = String::new();
        let mut cur_w = 0.0f32;
        for ch in s.chars() {
            if ch == '\r' {
                continue;
            }
            if ch == '\n' {
                out.push(std::mem::take(&mut cur));
                cur_w = 0.0;
                continue;
            }
            let cw = adv(ch);
            if cur_w + cw > max_w && !cur.is_empty() {
                // 英文单词尽量整词换行：当前行末尾是 ASCII 单词且仍有空格就回退到空格。
                let ascii_word = ch.is_ascii_alphanumeric()
                    && cur.chars().last().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false);
                if ascii_word {
                    if let Some(sp) = cur.rfind(' ') {
                        let tail = cur[sp + 1..].to_string();
                        if !tail.is_empty() && cur[..sp].chars().count() > 0 {
                            cur.truncate(sp);
                            out.push(std::mem::take(&mut cur));
                            cur = tail;
                            cur_w = cur.chars().map(adv).sum();
                        } else {
                            out.push(std::mem::take(&mut cur));
                            cur_w = 0.0;
                        }
                    } else {
                        out.push(std::mem::take(&mut cur));
                        cur_w = 0.0;
                    }
                } else {
                    // 行首不放收尾标点：把上一行最后一个字一起挪下来。
                    if is_no_line_start(ch) && cur.chars().count() > 1 {
                        let last = cur.chars().next_back().unwrap();
                        cur.pop();
                        out.push(std::mem::take(&mut cur));
                        cur.push(last);
                        cur_w = adv(last);
                    } else {
                        out.push(std::mem::take(&mut cur));
                        cur_w = 0.0;
                    }
                }
                if ch == ' ' && cur.is_empty() {
                    continue;
                }
            }
            cur.push(ch);
            cur_w += cw;
        }
        if !cur.is_empty() || out.is_empty() {
            out.push(cur);
        }
        out
    }

    /// 绘制一段自动换行的文字块（左上角 `x, top`），返回占用高度。
    #[allow(clippy::too_many_arguments)]
    pub fn text_block(
        &mut self,
        s: &str,
        x: f32,
        top: f32,
        max_w: f32,
        px: f32,
        line_h: f32,
        color: Color,
        bold: bool,
    ) -> f32 {
        let lines = self.wrap_text(s, max_w, px, bold);
        let mut y = top;
        for line in &lines {
            self.text_left(line, x, y + line_h * 0.5, px, color, bold);
            y += line_h;
        }
        y - top
    }

    // ---------------- 图片 ----------------

    /// 贴图到 `dst`（UI 点），`radius` 圆角，`alpha` 整体透明度。
    pub fn draw_pic(&mut self, pic: &Pic, dst: Rect, radius: f32, alpha: f32) {
        self.draw_pic_scaled(pic, dst, radius, alpha);
    }

    fn draw_pic_scaled(&mut self, pic: &Pic, dst: Rect, radius: f32, alpha: f32) {
        if pic.w == 0 || pic.h == 0 || alpha <= 0.001 || dst.w <= 0.0 || dst.h <= 0.0 {
            return;
        }
        let s = self.scale;
        let fx0 = dst.x * s;
        let fy0 = dst.y * s;
        let fx1 = dst.right() * s;
        let fy1 = dst.bottom() * s;
        let rad = (radius * s).min((fx1 - fx0) * 0.5).min((fy1 - fy0) * 0.5).max(0.0);
        let Some((cx0, cy0, cx1, cy1)) =
            self.clip_to(fx0.floor() as i32, fy0.floor() as i32, fx1.ceil() as i32, fy1.ceil() as i32)
        else {
            return;
        };
        let pw = pic.w as usize;
        let ph = pic.h as usize;
        let pstride = pw * 4;
        let sw = self.surface.width() as usize;
        let stride = sw * 4;
        let src = &pic.data;
        let data = self.surface.pixels_mut();
        let a_global = alpha.clamp(0.0, 1.0);

        // 1:1 快速路径：目标尺寸与图片相同（误差 < 0.75px）且无圆角。
        if rad < 0.5
            && (fx1 - fx0 - pw as f32).abs() < 0.75
            && (fy1 - fy0 - ph as f32).abs() < 0.75
        {
            let dx = fx0.round() as i32;
            let dy = fy0.round() as i32;
            for py in cy0..cy1 {
                let sy = py - dy;
                if sy < 0 || sy >= ph as i32 {
                    continue;
                }
                let srow = sy as usize * pstride;
                let drow = py as usize * stride;
                if a_global > 0.999 {
                    // 目标可能有一部分被裁剪到屏幕外：把拷贝范围夹回图片左上/右下边界，
                    // 否则 `cx0 - dx` 为负会变成巨大的 usize 下标（曾导致快速路径 panic）。
                    let sx0 = cx0.max(dx);
                    let sx1 = cx1.min(dx + pw as i32);
                    if sx1 <= sx0 {
                        continue;
                    }
                    let len = (sx1 - sx0) as usize * 4;
                    let so = srow + (sx0 - dx) as usize * 4;
                    let dofs = drow + sx0 as usize * 4;
                    data[dofs..dofs + len].copy_from_slice(&src[so..so + len]);
                } else {
                    for px in cx0..cx1 {
                        let sx = px - dx;
                        if sx < 0 || sx >= pw as i32 {
                            continue;
                        }
                        let so = srow + sx as usize * 4;
                        let mut c = [src[so], src[so + 1], src[so + 2], src[so + 3]];
                        c[0] = (c[0] as f32 * a_global) as u8;
                        c[1] = (c[1] as f32 * a_global) as u8;
                        c[2] = (c[2] as f32 * a_global) as u8;
                        c[3] = (c[3] as f32 * a_global) as u8;
                        let dofs = drow + px as usize * 4;
                        blend_px(&mut data[dofs..dofs + 4], c);
                    }
                }
            }
            return;
        }

        // 双线性缩放快速路径：无圆角、整体不透明（图片放大 / 封面缩放都走这里）。
// 用 16.16 定点权重 + 按列预计算 x 采样点，去掉逐像素 f32 与覆盖率判断；
// 缩放时每个屏幕像素只做几次整数乘加，避免 1080p 全屏双线性把 UI 线程拖到 20ms+。
if rad < 0.5 && a_global > 0.999 && pw > 0 && ph > 0 {
            let dw = (fx1 - fx0).max(1.0);
            let dh = (fy1 - fy0).max(1.0);
            let base = cx0.max(fx0.floor() as i32);
            let end = cx1.min(fx1.ceil() as i32);
            if end > base {
                // (sx0, sx1, wx, 1-wx) 按 16 位定点
                let mut xtab: Vec<(usize, usize, u32, u32)> = Vec::with_capacity((end - base) as usize);
                for px in base..end {
                    let u = (((px as f32 + 0.5 - fx0) / dw) * pw as f32 - 0.5)
                        .clamp(0.0, (pw - 1) as f32);
                    let fx = (u * 65536.0).round() as u32;
                    let sx0 = (fx >> 16) as usize;
                    let sx1 = (sx0 + 1).min(pw - 1);
                    let wx = fx & 0xffff;
                    xtab.push((sx0, sx1, wx, 65536 - wx));
                }
                for py in cy0..cy1 {
                    let v = (((py as f32 + 0.5 - fy0) / dh) * ph as f32 - 0.5)
                        .clamp(0.0, (ph - 1) as f32);
                    let fy = (v * 65536.0).round() as u32;
                    let sy0 = (fy >> 16) as usize;
                    let sy1 = (sy0 + 1).min(ph - 1);
                    let wy = fy & 0xffff;
                    let wy0 = 65536 - wy;
                    let r0 = sy0 * pstride;
                    let r1 = sy1 * pstride;
                    let drow = py as usize * stride + (base as usize) * 4;
                    for (i, &(sx0, sx1, wx, wx0)) in xtab.iter().enumerate() {
                        let w00 = (wx0 as u64) * (wy0 as u64);
                        let w01 = (wx as u64) * (wy0 as u64);
                        let w10 = (wx0 as u64) * (wy as u64);
                        let w11 = (wx as u64) * (wy as u64);
                        let i00 = r0 + sx0 * 4;
                        let i01 = r0 + sx1 * 4;
                        let i10 = r1 + sx0 * 4;
                        let i11 = r1 + sx1 * 4;
                        let mut c = [0u8; 4];
                        for ch in 0..4 {
                            let acc = src[i00 + ch] as u64 * w00
                                + src[i01 + ch] as u64 * w01
                                + src[i10 + ch] as u64 * w10
                                + src[i11 + ch] as u64 * w11;
                            c[ch] = ((acc + (1u64 << 31)) >> 32) as u8;
                        }
                        let o = drow + i * 4;
                        if c[3] >= 255 {
                            data[o..o + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
                        } else {
                            blend_px(&mut data[o..o + 4], c);
                        }
                    }
                    }
                return;
            }
        }

        // 1:1 + 圆角快速路径：放大镜这类「像素尺寸刚好等于目标尺寸」的小图只做逐行
        // 圆角跨度 + 直行整段拷贝，不再对每个像素重复 f32 双线性。圆角上下两小段
        // 仍按有符号距离算覆盖率，保证圆角边缘平滑。
        if rad >= 0.5
            && (fx1 - fx0 - pw as f32).abs() < 0.75
            && (fy1 - fy0 - ph as f32).abs() < 0.75
        {
            let dx = fx0.round() as i32;
            let dy = fy0.round() as i32;
            let blend_cov = |data: &mut [u8], px: i32, py: i32, sy: usize, cyc: f32| {
                let sx = px - dx;
                if sx < 0 || sx >= pw as i32 {
                    return;
                }
                let cov = (0.5 - rrect_sdf(px as f32 + 0.5, cyc, fx0, fy0, fx1, fy1, rad)).clamp(0.0, 1.0);
                let k = a_global * cov;
                if k <= 0.002 {
                    return;
                }
                let so = sy * pstride + sx as usize * 4;
                let c = [
                    (src[so] as f32 * k) as u8,
                    (src[so + 1] as f32 * k) as u8,
                    (src[so + 2] as f32 * k) as u8,
                    (src[so + 3] as f32 * k) as u8,
                ];
                let dofs = py as usize * stride + px as usize * 4;
                blend_px(&mut data[dofs..dofs + 4], c);
            };
            for py in cy0..cy1 {
                let sy = py - dy;
                if sy < 0 || sy >= ph as i32 {
                    continue;
                }
                let cyc = py as f32 + 0.5;
                let (lx, rx) = rrect_row_span(cyc, fx0, fy0, fx1, fy1, rad);
                let xa = (lx.floor() as i32).max(cx0);
                let xb = (rx.ceil() as i32).min(cx1);
                if xb <= xa {
                    continue;
                }
                let sy_usize = sy as usize;
                if cyc < fy0 + rad || cyc > fy1 - rad {
                    // 圆角上下弧段：像素数很少，逐像素按 SDF 覆盖率混合。
                    for px in xa..xb {
                        blend_cov(data, px, py, sy_usize, cyc);
                    }
                    continue;
                }
                // 中间直行：左右边缘按 SDF 覆盖率混合，中间整段直接拷贝。
                let inner_a = (lx.ceil() as i32).max(xa).min(xb);
                let inner_b = ((rx - 0.5).floor() as i32 + 1).min(xb).max(inner_a);
                for px in xa..inner_a {
                    blend_cov(data, px, py, sy_usize, cyc);
                }
                if inner_b > inner_a && a_global > 0.999 {
                    let so = sy_usize * pstride + (inner_a - dx) as usize * 4;
                    let dofs = py as usize * stride + inner_a as usize * 4;
                    let len = (inner_b - inner_a) as usize * 4;
                    data[dofs..dofs + len].copy_from_slice(&src[so..so + len]);
                } else {
                    for px in inner_a..inner_b {
                        let sx = px - dx;
                        if sx < 0 || sx >= pw as i32 {
                            continue;
                        }
                        let so = sy_usize * pstride + sx as usize * 4;
                        let c = [
                            (src[so] as f32 * a_global) as u8,
                            (src[so + 1] as f32 * a_global) as u8,
                            (src[so + 2] as f32 * a_global) as u8,
                            (src[so + 3] as f32 * a_global) as u8,
                        ];
                        let dofs = py as usize * stride + px as usize * 4;
                        blend_px(&mut data[dofs..dofs + 4], c);
                    }
                }
                for px in inner_b..xb {
                    blend_cov(data, px, py, sy_usize, cyc);
                }
            }
            return;
        }

        // 双线性缩放 + 圆角覆盖率。
        let dw = (fx1 - fx0).max(1.0);
        let dh = (fy1 - fy0).max(1.0);
        for py in cy0..cy1 {
            let cy = py as f32 + 0.5;
            let (lx, rx) = if rad >= 0.5 {
                rrect_row_span(cy, fx0, fy0, fx1, fy1, rad)
            } else {
                (fx0, fx1)
            };
            let x_start = (lx.max(cx0 as f32)).floor() as i32;
            let x_end = (rx.min(cx1 as f32)).ceil() as i32;
            if x_end <= x_start {
                continue;
            }
            let v = ((cy - fy0) / dh * ph as f32 - 0.5).clamp(0.0, (ph - 1) as f32);
            let sy0 = v.floor() as usize;
            let sy1 = (sy0 + 1).min(ph - 1);
            let fy = v - sy0 as f32;
            let drow = py as usize * stride;
            for px in (x_start.max(cx0))..(x_end.min(cx1)) {
                let cx = px as f32 + 0.5;
                let cov = if rad >= 0.5 {
                    (0.5 - rrect_sdf(cx, cy, fx0, fy0, fx1, fy1, rad)).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                if cov <= 0.002 {
                    continue;
                }
                let u = ((cx - fx0) / dw * pw as f32 - 0.5).clamp(0.0, (pw - 1) as f32);
                let sx0 = u.floor() as usize;
                let sx1 = (sx0 + 1).min(pw - 1);
                let fx = u - sx0 as f32;
                let i00 = sy0 * pstride + sx0 * 4;
                let i01 = sy0 * pstride + sx1 * 4;
                let i10 = sy1 * pstride + sx0 * 4;
                let i11 = sy1 * pstride + sx1 * 4;
                let w00 = (1.0 - fx) * (1.0 - fy);
                let w01 = fx * (1.0 - fy);
                let w10 = (1.0 - fx) * fy;
                let w11 = fx * fy;
                let k = a_global * cov;
                let mut c = [0u8; 4];
                for ch in 0..4 {
                    let v = src[i00 + ch] as f32 * w00
                        + src[i01 + ch] as f32 * w01
                        + src[i10 + ch] as f32 * w10
                        + src[i11 + ch] as f32 * w11;
                    c[ch] = (v * k) as u8;
                }
                let dofs = drow + px as usize * 4;
                blend_px(&mut data[dofs..dofs + 4], c);
            }
        }
    }

    /// 等比例把 `pic` 放进 `box_r` 内（居中），返回实际绘制矩形。
    pub fn pic_contain(box_r: Rect, pic: &Pic) -> Rect {
        if pic.w == 0 || pic.h == 0 {
            return box_r;
        }
        let ar = pic.w as f32 / pic.h as f32;
        let br = box_r.w / box_r.h.max(1.0);
        if ar > br {
            let h = box_r.w / ar;
            Rect::new(box_r.x, box_r.cy() - h * 0.5, box_r.w, h)
        } else {
            let w = box_r.h * ar;
            Rect::new(box_r.cx() - w * 0.5, box_r.y, w, box_r.h)
        }
    }

    // ---------------- 图标 ----------------

    pub fn icon(&mut self, icon: Icon, cx: f32, cy: f32, size: f32, color: Color, stroke: f32) {
        let s = size;
        let p = |ux: f32, uy: f32| -> (f32, f32) { (cx + ux * s, cy + uy * s) };
        let seg = |a: (f32, f32), b: (f32, f32), this: &mut Self| {
            let (x0, y0) = p(a.0, a.1);
            let (x1, y1) = p(b.0, b.1);
            this.line(x0, y0, x1, y1, stroke, color);
        };
        match icon {
            Icon::Back => {
                seg((0.26, 0.0), (-0.26, 0.0), self);
                let a = p(0.0, -0.24);
                let b = p(-0.26, 0.0);
                let c = p(0.0, 0.24);
                self.line(a.0, a.1, b.0, b.1, stroke, color);
                self.line(b.0, b.1, c.0, c.1, stroke, color);
            }
            Icon::Close => {
                seg((-0.24, -0.24), (0.24, 0.24), self);
                seg((0.24, -0.24), (-0.24, 0.24), self);
            }
            Icon::Search => {
                let (ccx, ccy) = p(-0.08, -0.08);
                self.stroke_circle(ccx, ccy, 0.21 * s, stroke, color);
                seg((0.08, 0.08), (0.30, 0.30), self);
            }
            Icon::Plus => {
                seg((-0.28, 0.0), (0.28, 0.0), self);
                seg((0.0, -0.28), (0.0, 0.28), self);
            }
            Icon::Minus => {
                seg((-0.28, 0.0), (0.28, 0.0), self);
            }
            Icon::Check => {
                let a = p(-0.28, 0.02);
                let b = p(-0.08, 0.22);
                let c = p(0.30, -0.22);
                self.line(a.0, a.1, b.0, b.1, stroke, color);
                self.line(b.0, b.1, c.0, c.1, stroke, color);
            }
            Icon::ChevronLeft => {
                let a = p(0.10, -0.26);
                let b = p(-0.16, 0.0);
                let c = p(0.10, 0.26);
                self.line(a.0, a.1, b.0, b.1, stroke, color);
                self.line(b.0, b.1, c.0, c.1, stroke, color);
            }
            Icon::ChevronRight => {
                let a = p(-0.10, -0.26);
                let b = p(0.16, 0.0);
                let c = p(-0.10, 0.26);
                self.line(a.0, a.1, b.0, b.1, stroke, color);
                self.line(b.0, b.1, c.0, c.1, stroke, color);
            }
            Icon::ChevronDown => {
                let a = p(-0.26, -0.10);
                let b = p(0.0, 0.16);
                let c = p(0.26, -0.10);
                self.line(a.0, a.1, b.0, b.1, stroke, color);
                self.line(b.0, b.1, c.0, c.1, stroke, color);
            }
            Icon::ChevronUp => {
                let a = p(-0.26, 0.10);
                let b = p(0.0, -0.16);
                let c = p(0.26, 0.10);
                self.line(a.0, a.1, b.0, b.1, stroke, color);
                self.line(b.0, b.1, c.0, c.1, stroke, color);
            }
            Icon::Menu => {
                for y in [-0.22f32, 0.0, 0.22] {
                    let (dx, dy) = p(-0.34, y);
                    let (dx2, _) = p(0.30, y);
                    let r = stroke * 0.62;
                    self.fill_circle(dx, dy, r, color);
                    self.line(dx2 - 0.0, dy, dx + 0.02, dy, stroke, color);
                }
            }
            Icon::Bookmark | Icon::BookmarkOn => {
                let pts = [
                    p(-0.21, -0.30),
                    p(0.21, -0.30),
                    p(0.21, 0.32),
                    p(0.0, 0.12),
                    p(-0.21, 0.32),
                ];
                if icon == Icon::BookmarkOn {
                    self.fill_poly(&pts, color);
                } else {
                    for w in pts.windows(2) {
                        self.line(w[0].0, w[0].1, w[1].0, w[1].1, stroke, color);
                    }
                    self.line(pts[0].0, pts[0].1, pts[4].0, pts[4].1, stroke, color);
                }
            }
            Icon::Sun => {
                let (ccx, ccy) = p(0.0, 0.0);
                self.fill_circle(ccx, ccy, 0.13 * s, color);
                for i in 0..8 {
                    let a = i as f32 * std::f32::consts::PI / 4.0;
                    let (ux, uy) = (a.cos() * 0.29, a.sin() * 0.29);
                    let (ix, iy) = (a.cos() * 0.20, a.sin() * 0.20);
                    let (x0, y0) = p(ix, iy);
                    let (x1, y1) = p(ux, uy);
                    self.line(x0, y0, x1, y1, stroke, color);
                }
            }
            Icon::Moon => {
                let (ccx, ccy) = p(0.0, 0.0);
                let (c2x, c2y) = p(0.16, -0.10);
                let r1 = 0.28 * s;
                let r2 = 0.24 * s;
                let b = Rect::new(cx - s * 0.5, cy - s * 0.5, s, s);
                let sc = self.scale;
                self.fill_sdf(b, color, |px, py| {
                    let d1 = ((px - ccx * sc).powi(2) + (py - ccy * sc).powi(2)).sqrt() - r1 * sc;
                    let d2 = ((px - c2x * sc).powi(2) + (py - c2y * sc).powi(2)).sqrt() - r2 * sc;
                    d1.max(-d2)
                });
            }
            Icon::Settings => {
                let (ccx, ccy) = p(0.0, 0.0);
                self.stroke_circle(ccx, ccy, 0.17 * s, stroke, color);
                self.fill_circle(ccx, ccy, 0.055 * s, color);
                for i in 0..8 {
                    let a = i as f32 * std::f32::consts::PI / 4.0;
                    let (x0, y0) = p(a.cos() * 0.24, a.sin() * 0.24);
                    let (x1, y1) = p(a.cos() * 0.33, a.sin() * 0.33);
                    self.line(x0, y0, x1, y1, stroke * 1.1, color);
                }
            }
            Icon::More => {
                for y in [-0.26f32, 0.0, 0.26] {
                    let (dx, dy) = p(0.0, y);
                    self.fill_circle(dx, dy, stroke * 0.72, color);
                }
            }
            Icon::Sort => {
                seg((-0.30, -0.20), (0.30, -0.20), self);
                seg((-0.30, 0.0), (0.10, 0.0), self);
                seg((-0.30, 0.20), (-0.08, 0.20), self);
            }
            Icon::Import => {
                seg((0.0, -0.30), (0.0, 0.10), self);
                seg((-0.18, -0.08), (0.0, 0.10), self);
                seg((0.18, -0.08), (0.0, 0.10), self);
                let a = p(-0.28, 0.14);
                let b = p(-0.28, 0.26);
                let c = p(0.28, 0.26);
                let d = p(0.28, 0.14);
                self.line(a.0, a.1, b.0, b.1, stroke, color);
                self.line(b.0, b.1, c.0, c.1, stroke, color);
                self.line(c.0, c.1, d.0, d.1, stroke, color);
            }
            Icon::Folder => {
                let pts = [
                    p(-0.15, 0.02),
                    p(-0.02, 0.02),
                    p(0.05, -0.10),
                    p(0.28, -0.10),
                    p(0.28, 0.24),
                    p(-0.28, 0.24),
                    p(-0.28, -0.10),
                    p(-0.15, -0.10),
                ];
                self.fill_poly(&pts, color);
            }
            Icon::File => {
                let pts = [
                    p(-0.20, -0.30),
                    p(0.08, -0.30),
                    p(0.22, -0.16),
                    p(0.22, 0.30),
                    p(-0.20, 0.30),
                ];
                for w in pts.windows(2) {
                    self.line(w[0].0, w[0].1, w[1].0, w[1].1, stroke, color);
                }
                self.line(pts[0].0, pts[0].1, pts[4].0, pts[4].1, stroke, color);
                seg((0.08, -0.30), (0.08, -0.16), self);
                seg((0.08, -0.16), (0.22, -0.16), self);
            }
            Icon::Refresh => {
                let (ccx, ccy) = p(0.0, 0.0);
                let r = 0.24 * s;
                let mut prev: Option<(f32, f32)> = None;
                for i in 0..=22 {
                    let a = (-0.9 + i as f32 * 4.6 / 22.0) + 0.6;
                    let (px, py) = (ccx + a.cos() * r, ccy + a.sin() * r);
                    if let Some((qx, qy)) = prev {
                        self.line(qx, qy, px, py, stroke, color);
                    }
                    prev = Some((px, py));
                }
                if let Some((ex, ey)) = prev {
                    self.line(ex, ey, ex - 0.13 * s, ey - 0.02 * s, stroke, color);
                    self.line(ex, ey, ex + 0.02 * s, ey + 0.14 * s, stroke, color);
                }
            }
            Icon::Trash => {
                seg((-0.30, -0.20), (0.30, -0.20), self);
                seg((-0.10, -0.30), (0.10, -0.30), self);
                let pts = [
                    p(-0.22, -0.20),
                    p(-0.18, 0.30),
                    p(0.18, 0.30),
                    p(0.22, -0.20),
                ];
                for w in pts.windows(2) {
                    self.line(w[0].0, w[0].1, w[1].0, w[1].1, stroke, color);
                }
                seg((-0.07, -0.10), (-0.07, 0.20), self);
                seg((0.07, -0.10), (0.07, 0.20), self);
            }
            Icon::Edit => {
                seg((-0.24, 0.24), (-0.10, 0.18), self);
                seg((-0.24, 0.24), (-0.18, 0.10), self);
                seg((-0.18, 0.10), (0.18, -0.26), self);
                seg((-0.10, 0.18), (0.26, -0.18), self);
                seg((0.18, -0.26), (0.26, -0.18), self);
            }
            Icon::Copy => {
                let a = Rect::from_ltrb(cx - 0.24 * s, cy - 0.10 * s, cx + 0.14 * s, cy + 0.28 * s);
                self.stroke_round_rect(a, 2.0, stroke, color);
                let b = Rect::from_ltrb(cx - 0.10 * s, cy - 0.28 * s, cx + 0.26 * s, cy + 0.08 * s);
                self.stroke_round_rect(b, 2.0, stroke, color);
            }
            Icon::Note => {
                let r = Rect::from_ltrb(cx - 0.26 * s, cy - 0.26 * s, cx + 0.26 * s, cy + 0.26 * s);
                self.stroke_round_rect(r, 3.0, stroke, color);
                seg((-0.14, -0.06), (0.14, -0.06), self);
                seg((-0.14, 0.08), (0.06, 0.08), self);
            }
            Icon::Info => {
                let (ccx, ccy) = p(0.0, 0.0);
                self.stroke_circle(ccx, ccy, 0.27 * s, stroke, color);
                self.fill_circle(ccx, ccy - 0.13 * s, stroke * 0.7, color);
                let (sx, sy0) = p(0.0, -0.04);
                let (_, sy1) = p(0.0, 0.15);
                self.line(sx, sy0, sx, sy1, stroke, color);
            }
            Icon::Home => {
                let a = p(-0.28, 0.0);
                let b = p(0.0, -0.28);
                let c = p(0.28, 0.0);
                self.line(a.0, a.1, b.0, b.1, stroke, color);
                self.line(b.0, b.1, c.0, c.1, stroke, color);
                let d = p(-0.21, -0.06);
                let e = p(-0.21, 0.28);
                let f = p(0.21, 0.28);
                let g = p(0.21, -0.06);
                self.line(d.0, d.1, e.0, e.1, stroke, color);
                self.line(e.0, e.1, f.0, f.1, stroke, color);
                self.line(f.0, f.1, g.0, g.1, stroke, color);
            }
            Icon::User => {
                let (ccx, ccy) = p(0.0, -0.14);
                self.stroke_circle(ccx, ccy, 0.15 * s, stroke, color);
                let mut prev: Option<(f32, f32)> = None;
                for i in 0..=14 {
                    let a = std::f32::consts::PI + i as f32 * std::f32::consts::PI / 14.0;
                    let (px, py) = p(a.cos() * 0.30, 0.32 + a.sin() * 0.28);
                    if let Some((qx, qy)) = prev {
                        self.line(qx, qy, px, py, stroke, color);
                    }
                    prev = Some((px, py));
                }
            }
            Icon::Clock => {
                let (ccx, ccy) = p(0.0, 0.0);
                self.stroke_circle(ccx, ccy, 0.27 * s, stroke, color);
                seg((0.0, 0.0), (0.0, -0.17), self);
                seg((0.0, 0.0), (0.12, 0.06), self);
            }
        }
    }
}

/// 圆角矩形在横坐标上的可见区间（物理像素坐标）。
#[inline]
fn rrect_row_span(cy: f32, x0: f32, y0: f32, x1: f32, y1: f32, rad: f32) -> (f32, f32) {
    if rad <= 0.0 {
        return (x0, x1);
    }
    let top = y0 + rad;
    let bot = y1 - rad;
    if cy >= top && cy <= bot {
        return (x0, x1);
    }
    let yc = if cy < top { top } else { bot };
    let dy = (cy - yc).abs().min(rad);
    let off = rad - (rad * rad - dy * dy).max(0.0).sqrt();
    (x0 + off, x1 - off)
}

fn is_no_line_start(ch: char) -> bool {
    matches!(
        ch,
        '，' | '。' | '、' | '；' | '：' | '！' | '？' | '）' | '》' | '」' | '』' | '】' | '…' | ',' | '.' | ';' | ':' | '!' | '?' | ')'
    )
}