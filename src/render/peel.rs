//! iReader 7.4 仿真翻页（effectMode=1）：纵向卷轴式剥页渲染（复刻手册 §4.2） + 逆向网格几何基准。
//!
//! - 几何：左上角 canonical 生成（三角型 / 左带型、front/back 角度表、seg0..seg6 顶点流），
//!   四种角的镜像（§4），animator mode0 指数缓动（§2.3）。`build_mesh` 等保留作逆向手册回归基准。
//! - 渲染（`draw_peel`）：按实测还原 iReader 7.4 的「纵向卷轴剥页」(vertical-axis page peel)：
//!   贯穿全高的竖直圆柱带（纸白→灰→深灰渐变、主题底色自适应、上下端 8dp 圆角），
//!   揭开侧 12dp / 静态页侧 6dp 软阴影；当前页未揭起部分原位不动，底层平铺相邻页。
//!   不再是 harism 四角斜卷，也不再对卷页做三角形贴图（旧实现慢且像彩色条纹）。

use crate::platform::cpu::CpuSurface;
use crate::ui::Pic;

#[derive(Clone, Copy, Default)]
pub struct V3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

pub struct StripMesh {
    pub pos: Vec<V3>,
    pub uv: Vec<[f32; 2]>,
    pub color: Vec<[f32; 4]>,
    /// 7 段各自终点（段 0 起点为 0）
    pub idx: [usize; 7],
}

// ---------------- animator mode0 指数缓动 ----------------

/// mode0：`u = p*8`，`u<1: u-1+e^-u`，否则 `(1-e^-1)(1-e^(1-u))+e^-1`，再除以 1/ease0(8) 归一。
pub fn ease0(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    let u = p * 8.0;
    let v = if u < 1.0 {
        u - 1.0 + (-u).exp()
    } else {
        (1.0 - (-1.0f32).exp()) * (1.0 - (1.0 - u).exp()) + (-1.0f32).exp()
    };
    (v * 1.00057673).clamp(0.0, 1.0)
}

// ---------------- canonical 左上角几何（dir=1） ----------------

fn wrap_point(flat: (f32, f32), theta: f32, nx: f32, ny: f32, l: f32, r: f32) -> V3 {
    let s = flat.0 * ny - flat.1 * nx;
    let rad = l - r * theta.sin();
    V3 {
        x: rad * nx + s * ny,
        y: rad * ny - s * nx,
        z: r * (1.0 - theta.cos()),
    }
}

fn flat_point(
    theta: f32,
    chain_b: bool,
    nx: f32,
    ny: f32,
    l: f32,
    r: f32,
    h: f32,
    left_band: bool,
) -> (f32, f32) {
    let rr = l - r * theta;
    if chain_b {
        (rr / nx, 0.0)
    } else if !left_band || rr < h * ny {
        (0.0, rr / ny)
    } else {
        ((rr - h * ny) / nx, h)
    }
}

fn clip_halfplane(
    poly: Vec<(f32, f32)>,
    nx: f32,
    ny: f32,
    bound: f32,
    keep_ge: bool,
) -> Vec<(f32, f32)> {
    let inside = |p: (f32, f32)| {
        let v = nx * p.0 + ny * p.1;
        if keep_ge {
            v >= bound
        } else {
            v <= bound
        }
    };
    if poly.is_empty() {
        return poly;
    }
    let mut out = Vec::new();
    let n = poly.len();
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        let ia = inside(a);
        let ib = inside(b);
        if ia {
            out.push(a);
        }
        if ia != ib {
            let va = nx * a.0 + ny * a.1;
            let vb = nx * b.0 + ny * b.1;
            let t = (bound - va) / (vb - va);
            out.push((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
        }
    }
    out
}

/// canonical 左页圆柱半径 `R = L/π`（与 `build_canonical` 同口径，供 seg6 用）。
fn canonical_radius(w: f32, h: f32, tx: f32, ty: f32) -> f32 {
    let tx = tx.max(1.0);
    let ty = ty.clamp(0.0, h);
    let d = (tx * tx + ty * ty).sqrt();
    if d <= 1e-4 {
        return 1.0;
    }
    let nx = tx / d;
    let l = d.min(w * nx);
    (l / std::f32::consts::PI).max(1e-3)
}

/// 左上角 canonical 生成：seg0..seg5 写入 `pos/uv/color`，`idx[0..6]` 为各段终点；
/// `idx[6]` 留 0（seg6 需要按输出 back 列重建，在 [`build_mesh`] 里补）。
fn build_canonical(w: f32, h: f32, tx: f32, ty: f32) -> StripMesh {
    let tx = tx.max(1.0);
    let ty = ty.clamp(0.0, h);
    let d = (tx * tx + ty * ty).sqrt().max(1e-4);
    let nx = tx / d;
    let ny = ty / d;
    let l = d.min(w * nx);
    let r = (l / std::f32::consts::PI).max(1e-3);
    let left_band = l >= h * ny;
    let theta_c = if left_band { (l - h * ny) / r } else { 0.0 };

    let deg9 = 9f32.to_radians();
    let mut front_angles: Vec<f32> = (0..=10).map(|j| j as f32 * deg9).collect();
    if left_band && theta_c < std::f32::consts::FRAC_PI_2 {
        front_angles.push(theta_c);
        front_angles.sort_by(|a, b| a.partial_cmp(b).unwrap());
    }
    let mut back_angles: Vec<f32> = vec![std::f32::consts::FRAC_PI_2];
    for j in 11..=20 {
        back_angles.push(j as f32 * deg9);
    }
    if left_band && theta_c > std::f32::consts::FRAC_PI_2 {
        back_angles.push(theta_c);
        back_angles[1..].sort_by(|a, b| a.partial_cmp(b).unwrap());
    }

    let mut m = StripMesh {
        pos: Vec::with_capacity(128),
        uv: Vec::with_capacity(128),
        color: Vec::with_capacity(128),
        idx: [0; 7],
    };
    let push = |m: &mut StripMesh, p: V3, uv: [f32; 2], c: [f32; 4]| {
        m.pos.push(p);
        m.uv.push(uv);
        m.color.push(c);
    };

    // seg0 static
    let bf = (l / nx, 0.0);
    let af = (0.0, if ny > 1e-6 { l / ny } else { h });
    let df = ((l - h * ny) / nx, h);
    if left_band {
        for (x, y) in [(w, h), (w, 0.0), bf, df] {
            push(&mut m, V3 { x, y, z: 0.0 }, [x / w, y / h], [1.0; 4]);
        }
    } else {
        for (x, y) in [(w, h), (w, 0.0), bf, af, (0.0, h)] {
            push(&mut m, V3 { x, y, z: 0.0 }, [x / w, y / h], [1.0; 4]);
        }
    }
    m.idx[0] = m.pos.len();

    // seg1 front：每列 [chainA, chainB]
    for &th in &front_angles {
        let fa = flat_point(th, false, nx, ny, l, r, h, left_band);
        let fb = flat_point(th, true, nx, ny, l, r, h, left_band);
        let c = (0.5 + 0.5 * th.cos()).clamp(0.0, 1.0);
        for flat in [fa, fb] {
            let p = wrap_point(flat, th, nx, ny, l, r);
            push(
                &mut m,
                p,
                [flat.0 / w, flat.1 / h],
                [c, c, c, 1.0],
            );
        }
    }
    m.idx[1] = m.pos.len();

    // seg2 back：第 0 列（θ=90°）复用 front 末列数据（UV 不镜像），顺序 [B, A]
    let th90 = std::f32::consts::FRAC_PI_2;
    let fa90 = flat_point(th90, false, nx, ny, l, r, h, left_band);
    let fb90 = flat_point(th90, true, nx, ny, l, r, h, left_band);
    let p_b90 = wrap_point(fb90, th90, nx, ny, l, r);
    let p_a90 = wrap_point(fa90, th90, nx, ny, l, r);
    push(&mut m, p_b90, [fb90.0 / w, fb90.1 / h], [0.6; 4]);
    push(&mut m, p_a90, [fa90.0 / w, fa90.1 / h], [0.6; 4]);
    for &th in &back_angles[1..] {
        let fb = flat_point(th, true, nx, ny, l, r, h, left_band);
        let fa = flat_point(th, false, nx, ny, l, r, h, left_band);
        let mut c = 0.6 - 0.4 * th.cos();
        if (th.to_degrees() - 108.0).abs() < 1e-3 {
            c = 0.82157; // 原生异常值：照搬
        }
        let c = c.clamp(0.0, 1.0);
        for flat in [fb, fa] {
            let p = wrap_point(flat, th, nx, ny, l, r);
            push(
                &mut m,
                p,
                [1.0 - flat.0 / w, flat.1 / h],
                [c, c, c, 1.0],
            );
        }
    }
    m.idx[2] = m.pos.len();

    // seg3 apex 退化三角形 ×3
    let fx = l * nx;
    let fy = l * ny;
    for _ in 0..3 {
        push(&mut m, V3 { x: fx, y: fy, z: 2.0 * r }, [1.0, 0.0], [1.0; 4]);
    }
    m.idx[3] = m.pos.len();

    // seg4 平铺补页（贴下一/上一页，把 static 挖去的角补成整页）
    if left_band {
        for (x, y) in [df, bf, (0.0, 0.0), (0.0, h)] {
            push(&mut m, V3 { x, y, z: 0.0 }, [x / w, y / h], [1.0; 4]);
        }
    } else {
        for (x, y) in [af, bf, (0.0, 0.0)] {
            push(&mut m, V3 { x, y, z: 0.0 }, [x / w, y / h], [1.0; 4]);
        }
    }
    m.idx[4] = m.pos.len();

    // seg5 折线内侧平面渐变阴影带
    let high = 0.95 * l;
    let low = l * (0.5 + 0.1 * ny * ny);
    let poly: Vec<(f32, f32)> = vec![(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)];
    let poly = clip_halfplane(poly, nx, ny, low, true);
    let poly = clip_halfplane(poly, nx, ny, high, false);
    for p in &poly {
        let val = nx * p.0 + ny * p.1;
        let a = if (val - high).abs() < 1e-3 { 1.0 } else { 0.0 };
        push(&mut m, V3 { x: p.0, y: p.1, z: 0.0 }, [0.0, 0.0], [0.0, 0.0, 0.0, a]);
    }
    m.idx[5] = m.pos.len();
    m.idx[6] = m.pos.len();
    m
}

/// 生成最终（已镜像 / 换序 / 重建 seg6）的翻页网格。
/// `tx, ty`：手指在**页面像素坐标**（左上原点，x 右 y 下，可超出页面）；
/// `right / bottom`：卷起的是右/下侧角（与 `0xd3944` 的镜像约定一致）。
pub fn build_mesh(w: f32, h: f32, tx: f32, ty: f32, right: bool, bottom: bool) -> StripMesh {
    let swap = right ^ bottom;
    let ctx = if right { w - tx } else { tx };
    let cty = if bottom { h - ty } else { ty };
    let r = canonical_radius(w, h, ctx, cty);
    let m = build_canonical(w, h, ctx, cty);

    let mut out = StripMesh {
        pos: Vec::with_capacity(128),
        uv: Vec::with_capacity(128),
        color: Vec::with_capacity(128),
        idx: [0; 7],
    };
    let mir = |x: f32, y: f32| -> (f32, f32) {
        (
            if right { w - x } else { x },
            if bottom { h - y } else { y },
        )
    };
    let mir_uv = |u: f32, v: f32| -> [f32; 2] {
        [
            if right { 1.0 - u } else { u },
            if bottom { 1.0 - v } else { v },
        ]
    };
    // 整段（可逆序）
    let push_whole = |out: &mut StripMesh, a: usize, b: usize, reverse: bool, uv_zero: bool| {
        let mut order: Vec<usize> = (a..b).collect();
        if reverse {
            order.reverse();
        }
        for i in order {
            let (x, y) = mir(m.pos[i].x, m.pos[i].y);
            out.pos.push(V3 { x, y, z: m.pos[i].z });
            out.uv.push(if uv_zero {
                [0.0, 0.0]
            } else {
                mir_uv(m.uv[i][0], m.uv[i][1])
            });
            out.color.push(m.color[i]);
        }
    };

    // seg0 static
    push_whole(&mut out, 0, m.idx[0], swap, false);
    out.idx[0] = out.pos.len();
    // seg1 front / seg2 back：swap 时每列两顶点交换
    for seg in 1..=2usize {
        let (a, b) = (m.idx[seg - 1], m.idx[seg]);
        let n = b - a;
        let mut i = 0;
        while i + 1 < n {
            let (p, q) = if swap { (a + i + 1, a + i) } else { (a + i, a + i + 1) };
            for idx in [p, q] {
                let (x, y) = mir(m.pos[idx].x, m.pos[idx].y);
                out.pos.push(V3 { x, y, z: m.pos[idx].z });
                out.uv.push(mir_uv(m.uv[idx][0], m.uv[idx][1]));
                out.color.push(m.color[idx]);
            }
            i += 2;
        }
        if i < n {
            let idx = a + i;
            let (x, y) = mir(m.pos[idx].x, m.pos[idx].y);
            out.pos.push(V3 { x, y, z: m.pos[idx].z });
            out.uv.push(mir_uv(m.uv[idx][0], m.uv[idx][1]));
            out.color.push(m.color[idx]);
        }
        out.idx[seg] = out.pos.len();
    }
    // seg3 apex（退化，顺序无所谓）
    push_whole(&mut out, m.idx[2], m.idx[3], false, false);
    out.idx[3] = out.pos.len();
    // seg4 补页
    push_whole(&mut out, m.idx[3], m.idx[4], swap, false);
    out.idx[4] = out.pos.len();
    // seg5 阴影带（UV 置 0）
    push_whole(&mut out, m.idx[4], m.idx[5], swap, true);
    out.idx[5] = out.pos.len();

    // seg6：从输出 back strip 列重建（§3.5 / §4）
    let back_start = out.idx[1];
    let back_end = out.idx[2];
    let ncols = (back_end - back_start) / 2;
    if ncols >= 2 {
        let mut surface: Vec<V3> = Vec::with_capacity(20);
        for k in (ncols - 10)..ncols {
            surface.push(out.pos[back_start + 2 * k]);
        }
        for k in (1..=10.min(ncols - 1)).rev() {
            surface.push(out.pos[back_start + 2 * k + 1]);
        }
        let sign = if right { -1.0 } else { 1.0 };
        let deg9 = 9f32.to_radians();
        for k in 0..surface.len().min(20) {
            let q = if k <= 9 { k } else { 19 - k };
            let ang = (q + 1) as f32 * deg9;
            let s = surface[k];
            let inner = V3 {
                x: s.x + sign * 0.15 * r * ang.sin(),
                y: s.y,
                z: r,
            };
            if !swap {
                out.pos.push(inner);
                out.uv.push([0.0, 0.0]);
                out.color.push([0.0, 0.0, 0.0, 0.0]);
                out.pos.push(s);
                out.uv.push([0.0, 0.0]);
                out.color.push([0.0, 0.0, 0.0, 0.12]);
            } else {
                out.pos.push(s);
                out.uv.push([0.0, 0.0]);
                out.color.push([0.0, 0.0, 0.0, 0.0]);
                out.pos.push(inner);
                out.uv.push([0.0, 0.0]);
                out.color.push([0.0, 0.0, 0.0, 0.12]);
            }
        }
    }
    out.idx[6] = out.pos.len();
    out
}

// ---------------- CPU 纵向卷轴剥页渲染（iReader 7.4 仿真，复刻手册 §4.2） ----------------
//
// iReader 7.4 的仿真翻页是「纵向卷轴式剥页」(vertical-axis page peel)：
// - 当前页未揭起部分停在原坐标（逐行 memcpy）；被揭开的地方在同一坐标平铺相邻页（最底层）。
// - 折线是贯穿页面全高的竖直圆柱带，带宽随拖动距离变化：
//   `band = clamp(20 + 0.22·拖动距离dp, 24, 120)dp`（手册实测 30~140px@720px 宽）。
// - 带内是翻起页的空白背面：沿宽度方向「纸白 → 灰 → 深灰」圆柱明暗渐变
//   （主题底色 × 1.00 → 1.045 微高光 → 0.835 → 0.66），夜间/自定义主题自动跟随底色。
// - 圆柱两侧软阴影：揭开侧（邻页上）12dp alpha 0.18→0；静态页侧 6dp alpha 0.12→0。
// - 带的上、下端各收窄（8dp 圆角）：手册「曲线仅在顶部/底部 6~10dp 略微收窄」。
// - 下一页(dir=+1)从右侧揭起：带占 `[fold_x, fold_x + band]`；
//   上一页(dir=-1)从左侧揭起：带占 `[fold_x - band, fold_x]`，明暗镜像。
// 每帧：邻页整屏铺底 → 当前页静态列逐行拷贝 → 圆柱带（LUT 直写，边界像素面积合成）→ 两侧阴影。
// 单线程 ~1.5ms（927×2007），无三角形贴图/模糊，翻页动画 220ms ease-out。

/// 圆柱带宽度（dp）：手册实测 `clamp(20 + 0.22·拖动距离dp, 24, 120)`。
pub fn peel_band_dp(drag_dp: f32) -> f32 {
    (20.0 + 0.22 * drag_dp.max(0.0)).clamp(24.0, 120.0)
}

/// 卷起页背面的圆柱明暗（相对纸张底色的倍数）：靠静态页一侧与纸面同色（1.0），
/// 0.12 处微高光 1.045，0.55 处中灰 0.835，外缘深灰 0.66。
pub fn peel_shade(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    if u < 0.12 {
        1.0 + 0.045 * (u / 0.12)
    } else if u < 0.55 {
        1.045 - 0.21 * ((u - 0.12) / 0.43)
    } else {
        0.835 - 0.175 * ((u - 0.55) / 0.45)
    }
}

/// 底层按列区间铺底：同尺寸拷贝对应列；异尺寸按最近邻；无邻页填主题底色。
/// 只填被揭开的那半屏（圆柱带 + 露出的邻页列），静态页列随后由 `cur` 覆盖，
/// 避免每帧先把邻页整屏拷一遍再被静态页盖掉（翻页每帧少半屏内存带宽）。
fn fill_base_cols(
    buf: &mut [u8],
    sw: usize,
    sh: usize,
    x0: usize,
    x1: usize,
    next: Option<&Pic>,
    bg: [u8; 4],
) {
    let x1 = x1.min(sw);
    if x1 <= x0 || sh == 0 {
        return;
    }
    let stride = sw * 4;
    match next {
        Some(n) if n.w as usize == sw && n.h as usize == sh && n.data.len() == buf.len() => {
            let a = x0 * 4;
            let b = x1 * 4;
            for y in 0..sh {
                let row = y * stride;
                buf[row + a..row + b].copy_from_slice(&n.data[row + a..row + b]);
            }
        }
        Some(n) if n.w > 0 && n.h > 0 && n.data.len() >= (n.w as usize) * (n.h as usize) * 4 => {
            let nw = n.w as usize;
            let nh = n.h as usize;
            let mut xmap = vec![0usize; x1 - x0];
            for (i, m) in xmap.iter_mut().enumerate() {
                *m = (((x0 + i) * nw) / sw).min(nw - 1);
            }
            for y in 0..sh {
                let srow = ((y * nh) / sh).min(nh - 1) * nw;
                let drow = y * sw;
                for i in 0..(x1 - x0) {
                    let so = (srow + xmap[i]) * 4;
                    let o = (drow + x0 + i) * 4;
                    buf[o..o + 4].copy_from_slice(&n.data[so..so + 4]);
                }
            }
        }
        _ => {
            let a = x0 * 4;
            let b = x1 * 4;
            for y in 0..sh {
                let row = y * stride;
                for px in buf[row + a..row + b].chunks_exact_mut(4) {
                    px.copy_from_slice(&bg);
                }
            }
        }
    }
}

/// 画一帧纵向卷轴剥页（全部几何量为像素）。
/// - `cur`：当前页；`next`：被揭开的相邻页（无则铺主题底色 `bg_premul`）。
/// - `dir = +1` 下一页（右侧揭起，带 `[fold_x, fold_x + band]`）；`dir = -1` 上一页（左侧揭起，带 `[fold_x - band, fold_x]`）。
/// - `fold_x` 允许在屏幕外：动画收尾时整条圆柱带滑出屏幕。
/// - `corner` 带端圆角半径（px）；`sh_wide` 揭开侧阴影宽（px）；`sh_narrow` 静态页侧阴影宽（px）。
///
/// 性能：占绝大多数的中段直边行，圆柱带内部色带与两侧阴影列只预计算一次，逐行只做
/// 「静态页整列 memcpy + 带内部列 memcpy + 每行 1~2 个边界像素合成 + ~40 列阴影压暗」；
/// 只有上下端 `corner` 范围内的圆角行才逐像素算带色。
#[allow(clippy::too_many_arguments)]
pub fn draw_peel(
    surface: &mut CpuSurface,
    cur: &Pic,
    next: Option<&Pic>,
    bg_premul: [u8; 4],
    dir: i8,
    fold_x: f32,
    band: f32,
    corner: f32,
    sh_wide: f32,
    sh_narrow: f32,
) {
    let (sw, sh) = surface.size();
    let (swz, shz) = (sw as usize, sh as usize);
    if swz == 0 || shz == 0 {
        return;
    }
    let wf = sw as f32;
    let hf = sh as f32;
    let next_dir = dir >= 0;
    let band = band.max(2.0);
    let fold = fold_x;
    let corner = corner.clamp(0.0, hf * 0.5 - 1.0);
    let sh_wide = sh_wide.max(0.0);
    let sh_narrow = sh_narrow.max(0.0);

    // 纸张底色 → 圆柱带明暗查找表（按距静态页一侧的距离 1px 一档，两个方向共用）
    let paper = [bg_premul[0] as f32, bg_premul[1] as f32, bg_premul[2] as f32];
    let nlut = (band.ceil() as usize) + 2;
    let mut lut = vec![[0u8; 3]; nlut];
    for (k, c) in lut.iter_mut().enumerate() {
        let u = (k as f32 + 0.5) / band;
        let s = peel_shade(u);
        c[0] = (paper[0] * s).min(255.0) as u8;
        c[1] = (paper[1] * s).min(255.0) as u8;
        c[2] = (paper[2] * s).min(255.0) as u8;
    }

    static PEEL_PROF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let prof = *PEEL_PROF.get_or_init(|| std::env::var_os("SUMIRE_T").is_some());
    let t0 = std::time::Instant::now();
    let buf = surface.pixels_mut();
    let stride = swz * 4;
    let t1 = std::time::Instant::now();

    let cw = cur.w as usize;
    let ch = cur.h as usize;
    let cur_same = cw == swz && ch == shz && cur.data.len() >= stride * shz;
    // 行高一致时按 1:1 逐行对齐，绝不做垂直缩放：宽度差 1px 也只水平夹取，
    // 否则 `y*ch/shz` 会让正文在翻页动画期间上下漂移（仿真翻页上下抖动）。
    let cur_hsame = ch == shz && cw > 0 && cur.data.len() >= cw * shz * 4;
    let fi = fold.floor();
    let frac = fold - fi;
    // 当前页完全占据的像素列（半开区间 [s0c, s1c)）；折线所在的半像素交给圆柱带合成
    let (s0, s1): (i64, i64) = if next_dir {
        (0, fi as i64)
    } else {
        ((fi as i64) + i64::from(frac > 0.001), swz as i64)
    };
    let s0c = s0.clamp(0, swz as i64) as usize;
    let s1c = s1.clamp(0, swz as i64) as usize;
    // 1) 底层只铺「会被揭开」的列：下一页从右揭 → 填 [s1c, sw)（折线右侧）；上一页从左揭 → 填 [0, s0c)。
    if next_dir {
        fill_base_cols(buf, swz, shz, s1c, swz, next, bg_premul);
    } else {
        fill_base_cols(buf, swz, shz, 0, s0c, next, bg_premul);
    }

    // 某列像素的圆柱带色：u=0 靠静态页（纸白）→ u=1 外缘（深灰）
    let band_rgb = |x: usize| -> [u8; 3] {
        let xf = x as f32;
        let u = if next_dir {
            (xf + 0.5 - fold) / band
        } else {
            (fold - xf - 0.5) / band
        };
        lut[((u.clamp(0.0, 1.0) * band) as usize).min(nlut - 1)]
    };

    // ---- 直边行（delta=0）预计算：圆柱带内部色带 + 边界列 + 两侧阴影列 ----
    let (b0s, b1s) = if next_dir {
        (fold, fold + band)
    } else {
        (fold - band, fold)
    };
    let mut int_first = 0usize;
    let mut int_last = 0usize;
    let mut have_int = false;
    // 边界列：(x, 当前页覆盖 c_s, 带覆盖 c_b, 带色)
    let mut edges: Vec<(usize, f32, f32, [u8; 3])> = Vec::new();
    {
        let sx0 = (b0s.floor() as i64).clamp(0, swz as i64) as usize;
        let sx1 = ((b1s.ceil() as i64) + 1).clamp(0, swz as i64) as usize;
        for x in sx0..sx1 {
            let xf = x as f32;
            let cb = ((xf + 1.0).min(b1s) - xf.max(b0s)).clamp(0.0, 1.0);
            if cb <= 0.001 {
                continue;
            }
            let cs = if frac > 0.001 && x == fi as usize {
                if next_dir {
                    frac
                } else {
                    1.0 - frac
                }
            } else {
                0.0
            };
            if cb >= 0.999 && cs <= 0.001 {
                if !have_int {
                    int_first = x;
                    have_int = true;
                }
                int_last = x + 1;
            } else {
                edges.push((x, cs, cb, band_rgb(x)));
            }
        }
    }
    // 带内部列色带（RGBA，alpha=255），逐行整段 memcpy
    let mut band_bytes: Vec<u8> = Vec::new();
    if int_last > int_first {
        band_bytes.reserve((int_last - int_first) * 4);
        for x in int_first..int_last {
            let c = band_rgb(x);
            band_bytes.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    // 阴影列：(x, keep=256*(1-alpha))；`sgn` 朝阴影方向为正
    let shadow_cols = |edge: f32, sgn: f32, width: f32, alpha: f32| -> Vec<(usize, u32)> {
        let mut v = Vec::new();
        if width <= 0.5 || edge <= 0.0 || edge >= wf {
            return v;
        }
        let (x0f, x1f) = if sgn > 0.0 {
            (edge, edge + width)
        } else {
            (edge - width, edge)
        };
        let x0 = (x0f.floor() as i64).max(0);
        let x1 = (x1f.ceil() as i64 + 1).min(swz as i64);
        for x in x0..x1 {
            let d = (x as f32 + 0.5 - edge) * sgn;
            if d < 0.0 || d >= width {
                continue;
            }
            let al = alpha * (1.0 - d / width);
            if al < 0.002 {
                continue;
            }
            v.push((x as usize, ((1.0 - al) * 256.0) as u32));
        }
        v
    };
    let sh_rev = shadow_cols(
        if next_dir { b1s } else { b0s },
        if next_dir { 1.0 } else { -1.0 },
        sh_wide,
        0.18,
    );
    let sh_nar = shadow_cols(
        fold,
        if next_dir { -1.0 } else { 1.0 },
        sh_narrow,
        0.12,
    );

    // 2) 逐行：静态页整列拷贝 → 圆柱带 → 两侧阴影
    for y in 0..shz {
        let row = y * stride;
        // 2a) 当前页未揭起部分（逐行连续 memcpy；异尺寸走最近邻）
        if s1c > s0c {
            if cur_same {
                let so = row + s0c * 4;
                buf[so..so + (s1c - s0c) * 4].copy_from_slice(&cur.data[so..so + (s1c - s0c) * 4]);
            } else if cur_hsame {
                for x in s0c..s1c {
                    let sx = x.min(cw - 1);
                    let so = (y * cw + sx) * 4;
                    let o = row + x * 4;
                    buf[o..o + 4].copy_from_slice(&cur.data[so..so + 4]);
                }
            } else if cw > 0 && ch > 0 {
                let sy = (y * ch / shz).min(ch - 1);
                for x in s0c..s1c {
                    let sx = (x * cw / swz).min(cw - 1);
                    let so = (sy * cw + sx) * 4;
                    let o = row + x * 4;
                    buf[o..o + 4].copy_from_slice(&cur.data[so..so + 4]);
                }
            }
        }
        // 2b) 圆柱带端部收窄量（顶部/底部 corner 范围内 delta>0 → 圆角行）
        let mut delta = 0.0f32;
        if corner > 0.5 {
            let d = (y as f32 + 0.5).min(hf - (y as f32 + 0.5));
            if d < corner {
                let t = corner - d;
                delta = corner - (corner * corner - t * t).max(0.0).sqrt();
            }
        }
        if delta <= 0.001 {
            // —— 直边行 ——
            if int_last > int_first {
                let so = int_first * 4;
                let n = (int_last - int_first) * 4;
                buf[row + so..row + so + n].copy_from_slice(&band_bytes[..n]);
            }
            for &(x, cs, cb, rgb) in &edges {
                compose_px(
                    buf, row + x * 4, x, y, cur, cur_hsame, swz, shz, cw, ch, cs, cb, rgb, paper,
                );
            }
            for &(x, k) in &sh_rev {
                darken_keep(buf, row + x * 4, k);
            }
            for &(x, k) in &sh_nar {
                darken_keep(buf, row + x * 4, k);
            }
        } else {
            // —— 圆角行：带两侧收窄（delta），逐像素算带色/覆盖率 ——
            let (b0, b1) = if next_dir {
                (fold + delta, fold + band - delta)
            } else {
                (fold - band + delta, fold - delta)
            };
            let bx0 = (b0.floor() as i64).clamp(0, swz as i64);
            let bx1 = ((b1.ceil() as i64) + 1).clamp(0, swz as i64);
            for x in bx0..bx1 {
                let xu = x as usize;
                let xf = x as f32;
                let cb = ((xf + 1.0).min(b1) - xf.max(b0)).clamp(0.0, 1.0);
                if cb <= 0.001 {
                    continue;
                }
                let cs = if frac > 0.001 && x == fi as i64 {
                    if next_dir {
                        frac
                    } else {
                        1.0 - frac
                    }
                } else {
                    0.0
                };
                compose_px(
                    buf,
                    row + xu * 4,
                    xu,
                    y,
                    cur,
                    cur_hsame,
                    swz,
                    shz,
                    cw,
                    ch,
                    cs,
                    cb,
                    band_rgb(xu),
                    paper,
                );
            }
            // 圆角行的揭开侧阴影跟着带外缘收窄
            let edge_rev = if next_dir {
                fold + band - delta
            } else {
                fold - band + delta
            };
            if sh_wide > 0.5 && edge_rev > 0.0 && edge_rev < wf {
                let sgn = if next_dir { 1.0 } else { -1.0 };
                let (x0f, x1f) = if sgn > 0.0 {
                    (edge_rev, edge_rev + sh_wide)
                } else {
                    (edge_rev - sh_wide, edge_rev)
                };
                for x in (x0f.floor() as i64).max(0)..(x1f.ceil() as i64 + 1).min(swz as i64) {
                    let d = (x as f32 + 0.5 - edge_rev) * sgn;
                    if d < 0.0 || d >= sh_wide {
                        continue;
                    }
                    let al = 0.18 * (1.0 - d / sh_wide);
                    if al < 0.002 {
                        continue;
                    }
                    darken_keep(buf, row + x as usize * 4, ((1.0 - al) * 256.0) as u32);
                }
            }
            if sh_narrow > 0.5 {
                let sgn = if next_dir { -1.0 } else { 1.0 };
                let (x0f, x1f) = if sgn > 0.0 {
                    (fold, fold + sh_narrow)
                } else {
                    (fold - sh_narrow, fold)
                };
                for x in (x0f.floor() as i64).max(0)..(x1f.ceil() as i64 + 1).min(swz as i64) {
                    let d = (x as f32 + 0.5 - fold) * sgn;
                    if d < 0.0 || d >= sh_narrow {
                        continue;
                    }
                    let al = 0.12 * (1.0 - d / sh_narrow);
                    if al < 0.002 {
                        continue;
                    }
                    darken_keep(buf, row + x as usize * 4, ((1.0 - al) * 256.0) as u32);
                }
            }
        }
    }

    if prof {
        let ms = |a: std::time::Instant, b: std::time::Instant| (b - a).as_secs_f64() * 1000.0;
        eprintln!(
            "peel stages: base {:.2} rows+band+shadow {:.2} ms ({}x{}, band {:.0}px)",
            ms(t0, t1),
            ms(t1, std::time::Instant::now()),
            swz,
            shz,
            band
        );
    }
}

/// 圆柱带边界像素合成：底层（buf 里现存的邻页/底色）×(1-c_s-c_b) + 当前页×c_s + 带色×c_b。
/// 三项按面积直接加权（不是先后 over），折线半像素处才不会把邻页漏出来。
#[allow(clippy::too_many_arguments)]
#[inline]
fn compose_px(
    buf: &mut [u8],
    o: usize,
    x: usize,
    y: usize,
    cur: &Pic,
    cur_hsame: bool,
    swz: usize,
    shz: usize,
    cw: usize,
    ch: usize,
    cs: f32,
    cb: f32,
    rgb: [u8; 3],
    paper: [f32; 3],
) {
    if cb >= 0.999 && cs <= 0.001 {
        buf[o] = rgb[0];
        buf[o + 1] = rgb[1];
        buf[o + 2] = rgb[2];
        buf[o + 3] = 255;
        return;
    }
    let (br, bg_, bb) = (buf[o] as f32, buf[o + 1] as f32, buf[o + 2] as f32);
    let (cr, cg, cb2) = if cs > 0.0 {
        if cur_hsame {
            let so = (y.min(ch - 1) * cw + x.min(cw - 1)) * 4;
            (cur.data[so] as f32, cur.data[so + 1] as f32, cur.data[so + 2] as f32)
        } else if cw > 0 && ch > 0 {
            let sx = (x * cw / swz).min(cw - 1);
            let sy = (y * ch / shz).min(ch - 1);
            let so = (sy * cw + sx) * 4;
            (cur.data[so] as f32, cur.data[so + 1] as f32, cur.data[so + 2] as f32)
        } else {
            (paper[0], paper[1], paper[2])
        }
    } else {
        (0.0, 0.0, 0.0)
    };
    let rest = (1.0 - cb - cs).clamp(0.0, 1.0);
    buf[o] = (br * rest + cr * cs + rgb[0] as f32 * cb + 0.5).clamp(0.0, 255.0) as u8;
    buf[o + 1] = (bg_ * rest + cg * cs + rgb[1] as f32 * cb + 0.5).clamp(0.0, 255.0) as u8;
    buf[o + 2] = (bb * rest + cb2 * cs + rgb[2] as f32 * cb + 0.5).clamp(0.0, 255.0) as u8;
    buf[o + 3] = 255;
}

/// 把单个像素按 keep=256×(1-alpha) 压暗。
#[inline]
fn darken_keep(buf: &mut [u8], o: usize, keep: u32) {
    buf[o] = ((buf[o] as u32 * keep + 128) >> 8) as u8;
    buf[o + 1] = ((buf[o + 1] as u32 * keep + 128) >> 8) as u8;
    buf[o + 2] = ((buf[o + 2] as u32 * keep + 128) >> 8) as u8;
}


#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn idx_and_layout_match_vectors() {
        // 手册 §8：1080×1920 canonical 左上
        let m = build_mesh(1080.0, 1920.0, 300.0, 200.0, false, false);
        assert_eq!(m.idx, [5, 27, 49, 52, 55, 59, 99]);
        let m = build_mesh(1080.0, 1920.0, 650.0, 200.0, false, false);
        assert_eq!(m.idx, [4, 28, 50, 53, 57, 62, 102]);
        let m = build_mesh(1080.0, 1920.0, 500.0, 50.0, false, false);
        assert_eq!(m.idx, [4, 26, 50, 53, 57, 61, 101]);
    }

    #[test]
    fn canonical_geometry_matches_doc() {
        // T=(300,200)：三角型，static B=(433.33,0) A=(0,650)
        let m = build_canonical(1080.0, 1920.0, 300.0, 200.0);
        // static: [(W,H),(W,0),Bf,Af,(0,H)]
        assert!(approx(m.pos[2].x, 433.333, 0.05), "Bf.x={}", m.pos[2].x);
        assert!(approx(m.pos[2].y, 0.0, 1e-3));
        assert!(approx(m.pos[3].x, 0.0, 1e-3));
        assert!(approx(m.pos[3].y, 650.0, 0.5), "Af.y={}", m.pos[3].y);
        // front θ=90 末列（第 10 列）颜色 0.5
        let last_col = m.idx[1] - 2;
        assert!(approx(m.color[last_col][0], 0.5, 1e-4));
        // back θ=108 异常颜色 0.82157（第 2 个非首列 = 列 2）
        let col2 = m.idx[1] + 4;
        assert!(approx(m.color[col2][0], 0.82157, 1e-4), "back108={}", m.color[col2][0]);
        // seg5 alpha：high 边 1，low 边 0，各 2 个
        let s5 = &m.color[m.idx[4]..m.idx[5]];
        let ones = s5.iter().filter(|c| (c[3] - 1.0).abs() < 1e-3).count();
        let zeros = s5.iter().filter(|c| c[3].abs() < 1e-3).count();
        assert_eq!((ones, zeros), (2, 2), "seg5 alphas {s5:?}");
    }

    #[test]
    fn left_top_seg6_matches_doc() {
        // 手册 §3.5 T=(300,200) 无插角：seg6 首对 (268.38,47.12,z114.77)α0, (265.68,47.12,z132.72)α.12
        let m = build_mesh(1080.0, 1920.0, 300.0, 200.0, false, false);
        assert_eq!(m.idx, [5, 27, 49, 52, 55, 59, 99]);
        let a = m.pos[m.idx[5]];
        let b = m.pos[m.idx[5] + 1];
        assert!(approx(a.x, 268.38, 0.1) && approx(a.y, 47.12, 0.1), "seg6 a ({}, {})", a.x, a.y);
        assert!(approx(b.x, 265.68, 0.1) && approx(b.y, 47.12, 0.1), "seg6 b ({}, {})", b.x, b.y);
        assert!(approx(a.z, 114.77, 0.3) && approx(b.z, 132.72, 0.3), "seg6 z ({}, {})", a.z, b.z);
        assert!(approx(m.color[m.idx[5]][3], 0.0, 1e-3));
        assert!(approx(m.color[m.idx[5] + 1][3], 0.12, 1e-3));
    }

    #[test]
    fn inserted_angle_left_band_matches_doc() {
        // T=(650,200)：左带 θc<90°，front 12 列 / idx [4,28,50,53,57,62,102]
        let m = build_mesh(1080.0, 1920.0, 650.0, 200.0, false, false);
        assert_eq!(m.idx, [4, 28, 50, 53, 57, 62, 102]);
        // 手册：static [(1080,1920),(1080,0),(711.54,0),(120.77,1920)]
        assert!(approx(m.pos[2].x, 711.54, 0.2) && approx(m.pos[2].y, 0.0, 0.1), "Bf ({}, {})", m.pos[2].x, m.pos[2].y);
        assert!(approx(m.pos[3].x, 120.77, 0.2) && approx(m.pos[3].y, 1920.0, 0.1), "Df ({}, {})", m.pos[3].x, m.pos[3].y);
        // T=(500,50)：左带 θc>90°，back 12 列（插角 111.56°），idx [4,26,50,53,57,61,101]
        let m2 = build_mesh(1080.0, 1920.0, 500.0, 50.0, false, false);
        assert_eq!(m2.idx, [4, 26, 50, 53, 57, 61, 101]);
        assert!(approx(m2.pos[2].x, 505.0, 0.3) && approx(m2.pos[3].x, 313.0, 0.3), "B/D ({}, {})", m2.pos[2].x, m2.pos[3].x);
        // seg6 首对 (354.4,14.9,159.9)α0, (350.6,14.9,209.4)α.12（插入角时内点仍按 9° 网格，原样保留）
        let a = m2.pos[m2.idx[5]];
        let b = m2.pos[m2.idx[5] + 1];
        assert!(approx(a.x, 354.4, 0.2) && approx(a.y, 14.9, 0.2), "seg6 a ({}, {})", a.x, a.y);
        assert!(approx(b.x, 350.6, 0.2) && approx(b.y, 14.9, 0.2), "seg6 b ({}, {})", b.x, b.y);
        assert!(approx(a.z, 159.9, 0.5) && approx(b.z, 209.4, 0.5), "seg6 z ({}, {})", a.z, b.z);
    }

    #[test]
    fn seg5_polygon_matches_doc() {
        // T=(300,200) seg5: [(0,617.5)α1,(411.67,0)α1,(230,0)α0,(0,345)α0]（按集合比对）
        let m = build_canonical(1080.0, 1920.0, 300.0, 200.0);
        let pts: Vec<(f32, f32, f32)> = (m.idx[4]..m.idx[5])
            .map(|i| (m.pos[i].x, m.pos[i].y, m.color[i][3]))
            .collect();
        let has = |x: f32, y: f32, a: f32| {
            pts.iter().any(|p| approx(p.0, x, 0.6) && approx(p.1, y, 0.6) && approx(p.2, a, 1e-3))
        };
        assert!(has(0.0, 617.5, 1.0), "{pts:?}");
        assert!(has(411.67, 0.0, 1.0), "{pts:?}");
        assert!(has(230.0, 0.0, 0.0), "{pts:?}");
        assert!(has(0.0, 345.0, 0.0), "{pts:?}");
    }

    #[test]
    fn right_page_mirror_and_seg6() {
        // 右页 T=(800,200) → 镜像 canonical (280,200)，三角型
        let m = build_mesh(1080.0, 1920.0, 800.0, 200.0, true, false);
        assert_eq!(m.idx, [5, 27, 49, 52, 55, 59, 99]);
        // 手册：右页 seg6 首对 (1014.03,313.52)α0, (1011.46,313.52)α.12
        let a = m.pos[m.idx[5]];
        let b = m.pos[m.idx[5] + 1];
        assert!(approx(a.x, 1014.03, 0.2) && approx(a.y, 313.52, 0.2), "seg6 a ({}, {})", a.x, a.y);
        assert!(approx(b.x, 1011.46, 0.2) && approx(b.y, 313.52, 0.2), "seg6 b ({}, {})", b.x, b.y);
        assert!(approx(m.color[m.idx[5]][3], 0.0, 1e-3));
        assert!(approx(m.color[m.idx[5] + 1][3], 0.12, 1e-3));
        // static 被镜像到右页：(280,200) → Bf.x=422.86 → 镜像后 657.14
        assert!(approx(m.pos[2].x, 1080.0 - 422.86, 0.2), "Bf.x={}", m.pos[2].x);
    }

    #[test]
    fn bottom_corner_swap_keeps_geometry_sane() {
        // 右下角：双轴镜像 swap=false；左下角：swap=true
        let m = build_mesh(1080.0, 1920.0, 300.0, 1720.0, false, true);
        assert_eq!(m.idx, [5, 27, 49, 52, 55, 59, 99]);
        // 手册：下角 seg6 首对 (70.68,1580.38)α0, (73.38,1580.38)α.12
        let a = m.pos[m.idx[5]];
        let b = m.pos[m.idx[5] + 1];
        assert!(approx(a.x, 70.68, 0.2) && approx(a.y, 1580.38, 0.2), "seg6 a ({}, {})", a.x, a.y);
        assert!(approx(b.x, 73.38, 0.2) && approx(b.y, 1580.38, 0.2), "seg6 b ({}, {})", b.x, b.y);
        let m2 = build_mesh(1080.0, 1920.0, 800.0, 1720.0, true, true);
        assert_eq!(m2.idx, [5, 27, 49, 52, 55, 59, 99]);
    }

    #[test]
    fn ease0_matches_measured_points() {
        let pts = [
            (0.016, 0.00786),
            (0.1, 0.24947),
            (0.116, 0.32353),
            (0.2, 0.65346),
            (0.416, 0.93892),
            (0.5, 0.96909),
            (0.8, 0.99772),
            (1.0, 1.0),
        ];
        for (p, want) in pts {
            let got = ease0(p);
            assert!((got - want).abs() < 0.0015, "ease0({p})={got} want {want}");
        }
    }

    #[test]
    fn peel_band_and_shade_match_manual() {
        // 手册 §4.2：带宽 clamp(20 + 0.22·d, 24, 120)dp
        assert!((peel_band_dp(0.0) - 24.0).abs() < 1e-4);
        assert!((peel_band_dp(50.0) - 31.0).abs() < 1e-4);
        assert!((peel_band_dp(300.0) - 86.0).abs() < 1e-4);
        assert!((peel_band_dp(1000.0) - 120.0).abs() < 1e-4);
        // 圆柱明暗：靠静态页 1.0 → 微高光 1.045 → 中灰 0.835 → 外缘 0.66
        assert!((peel_shade(0.0) - 1.0).abs() < 1e-4);
        assert!((peel_shade(0.12) - 1.045).abs() < 1e-4);
        assert!((peel_shade(0.55) - 0.835).abs() < 1e-4);
        assert!((peel_shade(1.0) - 0.66).abs() < 1e-4);
        // 单调：中段之后一路变暗
        let mut prev = peel_shade(0.55);
        for i in 1..=10 {
            let s = peel_shade(0.55 + 0.045 * i as f32);
            assert!(s < prev, "shade should fall at {i}: {s} vs {prev}");
            prev = s;
        }
    }

    #[test]
    fn full_flip_end_state_is_degenerate_static() {
        // 翻完：右页 canonical touch → (2W, 0)，折线推到最左，static 退化到 x≈0（整页让给下一张）
        let m = build_mesh(1080.0, 1920.0, -1080.0, 0.0, true, false);
        assert_eq!(m.idx[0], 4);
        for i in 0..4 {
            assert!(m.pos[i].x <= 1.0, "static[{i}].x={}", m.pos[i].x);
        }
        // seg4 补页（贴下一页）此时应覆盖整页：4 个角都在
        let s4: Vec<(f32, f32)> = (m.idx[3]..m.idx[4]).map(|i| (m.pos[i].x, m.pos[i].y)).collect();
        assert!(s4.iter().any(|p| p.0 <= 1.0 && p.1 <= 1.0), "seg4 缺左上角 {s4:?}");
        assert!(s4.iter().any(|p| p.0 >= 1079.0 && p.1 <= 1.0), "seg4 缺右上角 {s4:?}");
        assert!(s4.iter().any(|p| p.0 >= 1079.0 && p.1 >= 1919.0), "seg4 缺右下角 {s4:?}");
    }
}
