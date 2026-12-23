//! egui 图元的纯软件光栅化（路线 A 的 UI 落点）。
//!
//! egui 的 `Context` 只负责布局与交互，产出与后端无关的 [`ClippedPrimitive`]：
//! 一堆带纹理的三角形（`Mesh`）+ 裁剪矩形。GPU 后端（egui_glow）把它们喂给 GL，
//! 这里则直接扫描线光栅化进 [`CpuSurface`]，于是 UI 与正文页共用同一条上屏路径，
//! 整条 GL/EGL 栈可以彻底去掉。
//!
//! 关键约定：
//! - `Color32` 是**预乘** RGBA，与 `CpuSurface` 的像素格式完全一致，
//!   所以纹理可以直接存 `[u8; 4]`，混合公式是 `dst = src + dst * (1 - a)`，
//!   不存在「非预乘转预乘」的额外开销。
//! - 顶点坐标是逻辑点，乘 `pixels_per_point` 才是物理像素；裁剪矩形同理。
//! - 像素归属用「像素中心 + 左闭右开」：共享边的两个三角形不会重复混合
//!   （重复混合会让半透明色在接缝处变深），也不会漏画。
//!
//! 性能上按命中率分三条路径，而不是所有像素都走通用采样：
//! 1. **纹理与屏幕 1:1 对齐**（正文页画布就是整屏一张纹理，翻页每帧都重画）：
//!    像素中心正好压在纹素中心，双线性权重退化成 (1,0)，直接按行拷纹素；
//! 2. **源色恒定**（纯色矩形、面板底色、uv 恒定的网格）：整段只做混合；
//! 3. 其余才走双线性采样 + 顶点色插值，且采样权重用整数而不是 f32。
//!
//! 这三条路径不是微优化：一律走通用采样时，整屏 90 万像素 × 每个几十条指令，
//! 实测一帧要 180ms 以上；按行拷贝后同一帧只要几毫秒。
//! 另外三角形整体落在脏区外就跳过，`alpha == 0` 的像素不写。

use std::collections::HashMap;

use egui::epaint::textures::TexturesDelta;
use egui::epaint::{ClippedPrimitive, ImageData, Mesh, Primitive, TextureId};

use crate::platform::cpu::{CpuSurface, Rect};

/// 一张 CPU 侧纹理：紧密排布的预乘 RGBA。
#[derive(Clone)]
pub struct Texture {
    pub w: usize,
    pub h: usize,
    pub px: Vec<[u8; 4]>,
    /// 整张纹理是否完全不透明。1:1 路径靠它决定能不能整行 memcpy 上屏。
    /// 上传时顺手算出来，避免每帧再扫一遍 alpha。
    pub opaque: bool,
}

impl Texture {
    fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            px: vec![[0; 4]; w * h],
            opaque: false,
        }
    }

    /// 双线性采样，权重用整数（0..=256）而不是 f32：
    /// 每像素只有 16 次 u32 乘加，省掉 4 次浮点插值与 clamp。
    ///
    /// 预乘色可以直接逐通道线性插值：预乘语义下插值等价于先插值再乘 alpha。
    #[inline]
    fn sample(&self, u: f32, v: f32) -> [u8; 4] {
        if self.w == 0 || self.h == 0 {
            return WHITE;
        }
        // 归一化 uv → 纹素坐标。减 0.5 让采样点落在纹素中心，
        // 这样 uv=0 对应第一个纹素的左半边、uv=1 对应最后一个纹素的右半边，
        // 与 GL 的线性过滤口径一致（否则整张图会平移半个纹素）。
        let fx = (u * self.w as f32 - 0.5).clamp(-0.5, self.w as f32 - 0.5);
        let fy = (v * self.h as f32 - 0.5).clamp(-0.5, self.h as f32 - 0.5);
        let (x0, y0) = (floor_i(fx), floor_i(fy));
        let tx = ((fx - x0 as f32) * 256.0) as u32;
        let ty = ((fy - y0 as f32) * 256.0) as u32;
        let max_x = self.w as i32 - 1;
        let max_y = self.h as i32 - 1;
        let x0c = x0.clamp(0, max_x) as usize;
        let y0c = y0.clamp(0, max_y) as usize;
        let x1 = (x0 + 1).clamp(0, max_x) as usize;
        let y1 = (y0 + 1).clamp(0, max_y) as usize;
        let w00 = (256 - tx) * (256 - ty);
        let w10 = tx * (256 - ty);
        let w01 = (256 - tx) * ty;
        let w11 = tx * ty;
        let r0 = y0c * self.w;
        let r1 = y1 * self.w;
        let p00 = self.px[r0 + x0c];
        let p10 = self.px[r0 + x1];
        let p01 = self.px[r1 + x0c];
        let p11 = self.px[r1 + x1];
        let mut out = [0u8; 4];
        for i in 0..4 {
            let s = p00[i] as u32 * w00
                + p10[i] as u32 * w10
                + p01[i] as u32 * w01
                + p11[i] as u32 * w11;
            out[i] = ((s + 32768) >> 16) as u8;
        }
        out
    }
}

/// egui 纹理表：吃掉 `TexturesDelta`（全量上传与局部补丁都支持）。
#[derive(Default)]
pub struct TextureStore {
    map: HashMap<TextureId, Texture>,
}

impl TextureStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }

    pub fn get(&self, id: TextureId) -> Option<&Texture> {
        self.map.get(&id)
    }

    /// 应用一帧的纹理增量并**消费**它：先写入，再释放。
    ///
    /// egui 约定 `free` 的本义是「本帧画完之后再释放」（见 epaint `TexturesDelta::free`
    /// 的注释）。之前这里把 free 放在 raster 之前执行：当某张贴图在本帧被画进图元、
    /// 同时又在本帧里丢掉最后一个 `TextureHandle`（翻页落位时 `put_cache` 淘汰掉
    /// 邻页纹理正好发生）时，贴图会在光栅化前被摘掉，整页退化成缺纹理的纯白——
    /// 这就是「翻到第 10 页以后每次翻页闪一帧白」的根因。
    ///
    /// 取 `&mut` 而不是 `&`：`TexturesDelta` 带「必须被消费」的 Drop 检查，
    /// 只读不清理会在析构时 panic（egui 用这个保护防止后端漏掉纹理更新）。
    pub fn apply(&mut self, delta: &mut TexturesDelta) {
        self.apply_set(delta);
        self.apply_free(delta);
    }

    /// 本帧要画的纹理更新：在光栅化之前调用。
    pub fn apply_set(&mut self, delta: &mut TexturesDelta) {
        for (id, patches) in &delta.set {
            for patch in patches {
                self.upsert(*id, patch);
            }
        }
        delta.set.clear();
    }

    /// 本帧不再被引用的纹理：必须在光栅化之后再释放，避免误伤本帧还在画的图元。
    pub fn apply_free(&mut self, delta: &mut TexturesDelta) {
        for id in &delta.free {
            self.map.remove(id);
        }
        delta.free.clear();
    }

    fn upsert(&mut self, id: TextureId, patch: &egui::epaint::ImageDelta) {
        let ImageData::Color(img) = &patch.image;
        let w = img.width();
        let h = img.height();
        let src = img.pixels();
        match patch.pos {
            None => {
                let mut tex = Texture::new(w, h);
                let mut opaque = true;
                for (i, p) in src.iter().enumerate() {
                    let c = p.to_array();
                    opaque &= c[3] == 255;
                    tex.px[i] = c;
                }
                tex.opaque = opaque;
                self.map.insert(id, tex);
            }
            Some([ox, oy]) => {
                let Some(tex) = self.map.get_mut(&id) else {
                    // 补丁打在没有底图的纹理上：说明漏了整图上传，直接整张铺上，
                    // 比丢掉这块内容安全（否则那块区域会一直是空白）。
                    let mut fresh = Texture::new(ox + w, oy + h);
                    for y in 0..h {
                        for x in 0..w {
                            fresh.px[(oy + y) * fresh.w + ox + x] = src[y * w + x].to_array();
                        }
                    }
                    self.map.insert(id, fresh);
                    return;
                };
                let mut opaque = true;
                for y in 0..h {
                    for x in 0..w {
                        let c = src[y * w + x].to_array();
                        opaque &= c[3] == 255;
                        let dx = ox + x;
                        let dy = oy + y;
                        if dx < tex.w && dy < tex.h {
                            tex.px[dy * tex.w + dx] = c;
                        }
                    }
                }
                tex.opaque &= opaque;
            }
        }
    }
}

/// 一个待光栅化顶点（已换算成物理像素）。
#[derive(Clone, Copy)]
struct Vtx {
    x: f32,
    y: f32,
    u: f32,
    v: f32,
    c: [u8; 4],
}

/// 把一帧的 egui 图元画进 `surface`，返回本次实际覆盖的脏区。
///
/// `ppp` 是 `pixels_per_point`：egui 全程用逻辑点，物理像素 = 逻辑点 * ppp。
/// 只光栅化 `dirty` 与之相交的部分；`dirty` 为 `None` 表示整屏都可画。
pub fn raster_frame(
    surface: &mut CpuSurface,
    prims: &[ClippedPrimitive],
    textures: &TextureStore,
    ppp: f32,
    dirty: Option<Rect>,
) -> Option<Rect> {
    // 色阶查表缓存只在帧内有效：渐变端点色每帧都可能变（翻页进度、主题色），
    // 跨帧留着只会互相顶掉，所以每帧开头清空。`RefMut` 借不出闭包，整帧的
    // 光栅化放在闭包里跑。
    GRAD.with(|cell| {
        let mut grad = cell.borrow_mut();
        grad.clear();
        raster_frame_inner(surface, prims, textures, ppp, dirty, &mut grad)
    })
}

fn raster_frame_inner(
    surface: &mut CpuSurface,
    prims: &[ClippedPrimitive],
    textures: &TextureStore,
    ppp: f32,
    dirty: Option<Rect>,
    grad: &mut GradCache,
) -> Option<Rect> {
    let ppp = if ppp > 0.0 { ppp } else { 1.0 };
    let mut covered: Option<Rect> = None;
    let mut acc = |r: Rect| {
        covered = Some(match covered {
            Some(c) => c.union(r),
            None => r,
        });
    };

    for prim in prims {
        let clip = to_px(prim.clip_rect, ppp);
        let Some(clip) = clip.clip(surface.width(), surface.height()) else {
            continue;
        };
        let area = match dirty {
            Some(d) => match clip.intersect(d) {
                Some(a) => a,
                None => continue,
            },
            None => clip,
        };
        match &prim.primitive {
            Primitive::Mesh(mesh) => {
                if let Some(r) = raster_mesh(surface, mesh, clip, area, textures, ppp, &mut *grad) {
                    acc(r);
                }
            }
            Primitive::Clear(rect) => {
                // Clear 不混合，直接把该矩形刷成透明黑（对应 `Shape::Clear`）。
                let r = to_px(*rect, ppp).intersect(area);
                if let Some(r) = r {
                    surface.fill_rect(r, [0, 0, 0, 0]);
                    acc(r);
                }
            }
            // GL 自定义回调在 CPU 后端无法执行：跳过而不是整帧失败，
            // 免得一个回调让整个界面消失。
            Primitive::Callback(_) => {}
        }
    }
    covered
}

/// 逻辑点矩形 → 物理像素矩形（向外取整，避免边缘少画一行）。
fn to_px(r: egui::Rect, ppp: f32) -> Rect {
    let x0 = (r.min.x * ppp).floor().max(0.0) as u32;
    let y0 = (r.min.y * ppp).floor().max(0.0) as u32;
    let x1 = (r.max.x * ppp).ceil().max(0.0) as u32;
    let y1 = (r.max.y * ppp).ceil().max(0.0) as u32;
    Rect::new(x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0))
}

fn raster_mesh(
    surface: &mut CpuSurface,
    mesh: &Mesh,
    clip: Rect,
    area: Rect,
    textures: &TextureStore,
    ppp: f32,
    grad: &mut GradCache,
) -> Option<Rect> {
    if mesh.indices.len() < 3 || mesh.vertices.is_empty() {
        return None;
    }
    let tex = textures.get(mesh.texture_id);
    let n = mesh.vertices.len();
    // 不先整表转成 Vec：几千个三角形的 mesh 每帧都来一次分配+拷贝，
    // 这里按索引现取现转，成本摊在真正用到的那三个顶点上。
    let to_vtx = |i: usize| Vtx {
        x: mesh.vertices[i].pos.x * ppp,
        y: mesh.vertices[i].pos.y * ppp,
        u: mesh.vertices[i].uv.x,
        v: mesh.vertices[i].uv.y,
        c: mesh.vertices[i].color.to_array(),
    };

    let mut covered: Option<Rect> = None;
    let mut acc = |r: Rect| {
        covered = Some(match covered {
            Some(c) => c.union(r),
            None => r,
        });
    };
    for tri in mesh.indices.chunks_exact(3) {
        let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        if i0 >= n || i1 >= n || i2 >= n {
            continue;
        }
        let (a, b, c) = (to_vtx(i0), to_vtx(i1), to_vtx(i2));
        if let Some(r) = raster_tri(surface, tex, clip, area, &a, &b, &c, grad) {
            acc(r);
        }
    }
    covered
}

/// 扫描线光栅化一个三角形。
///
/// 三角形必凸，所以一条水平线与它的交集一定是一个区间 `[xl, xr)`：
/// 每行只需用三条边求这两个交点，再沿 x 线性插值 uv 与颜色，
/// 不必逐像素算重心坐标（那是 9 次乘加的浪费）。
///
/// 像素循环按命中率分三条路径（见模块文档）：1:1 纹理按行拷、
/// 常量源色整段混合、其余才双线性采样。
fn raster_tri(
    surface: &mut CpuSurface,
    tex: Option<&Texture>,
    clip: Rect,
    area: Rect,
    a: &Vtx,
    b: &Vtx,
    c: &Vtx,
    grad: &mut GradCache,
) -> Option<Rect> {
    let (min_x, max_x) = min_max3(a.x, b.x, c.x);
    let (min_y, max_y) = min_max3(a.y, b.y, c.y);
    // 顶点像素包围盒，与裁剪区、可画区求交：全在脏区外的三角形直接跳过。
    let bbox = Rect::new(
        floor_i(min_x).max(0) as u32,
        floor_i(min_y).max(0) as u32,
        (ceil_i(max_x) - floor_i(min_x)).max(0) as u32,
        (ceil_i(max_y) - floor_i(min_y)).max(0) as u32,
    );
    let r = bbox.intersect(clip)?.intersect(area)?;
    if r.is_empty() {
        return None;
    }

    let stride = surface.width() as usize * 4;
    // 光栅化要逐像素写：直接拿可变视图，脏区由我们按实际覆盖范围精确标。
    let buf = surface.region_mut(r)?;

    let flat_c = if a.c == b.c && b.c == c.c { Some(a.c) } else { None };
    let flat_uv = if a.u == b.u && b.u == c.u && a.v == b.v && b.v == c.v {
        Some((a.u, a.v))
    } else {
        None
    };
    // 轴对齐映射只在「顶点色恒定」时启用：翻页时页画布上盖的是一层整体 tint，
    // 顶点色真的在渐变（渐变网格）时仍然走通用采样。
    let shift = match (tex, flat_c) {
        (Some(t), Some(_)) => axis_origin(t, a, b, c),
        _ => None,
    };

    raster_spans(buf, stride, r, [a, b, c], tex, shift, flat_c, flat_uv, grad);
    Some(r)
}

/// 一行扫描线与三角形的交点：左右两端的 x、uv 与颜色。
struct SpanHit {
    xl: f32,
    xr: f32,
    ul: f32,
    vl: f32,
    ur: f32,
    vr: f32,
    cl: [u8; 4],
    cr: [u8; 4],
}

/// 求水平线与三条边的交点，取最左与最右。
///
/// `flat_c` 给出时三角形顶点色恒定，交点颜色直接取它：扫描线上颜色本就不变，
/// 逐通道插值（4 次 f32 取整 + 钳位）纯属白算。纯色网格、色阶网格的每一格
/// 都走这条路，翻页时每帧几百条扫描线，省下的是实打实的每行固定开销。
fn scan_row(edges: [(&Vtx, &Vtx); 3], yc: f32, flat_c: Option<[u8; 4]>) -> Option<SpanHit> {
    let mut left: Option<(f32, f32, f32, [u8; 4])> = None;
    let mut right: Option<(f32, f32, f32, [u8; 4])> = None;
    let mut found = 0usize;
    for (p, q) in edges {
        let (dy0, dy1) = (p.y - yc, q.y - yc);
        if (dy0 > 0.0 && dy1 > 0.0) || (dy0 < 0.0 && dy1 < 0.0) {
            continue;
        }
        let denom = q.y - p.y;
        if denom.abs() < 1e-9 {
            // 完全水平的边：两端点各自都是一个交点，单独处理，否则除以 0 得到 NaN。
            for v in [p, q] {
                let c = flat_c.unwrap_or(v.c);
                push_cross(&mut found, &mut left, &mut right, v.x, (v.u, v.v, v.x, c));
            }
            continue;
        }
        let s = (yc - p.y) / denom;
        if !(0.0..=1.0).contains(&s) {
            continue;
        }
        let x = p.x + (q.x - p.x) * s;
        let u = p.u + (q.u - p.u) * s;
        let v = p.v + (q.v - p.v) * s;
        // 端点同色的边（色阶网格里除了横向那条，两条竖边都是同色）不必插值：
        // 交点色就是端点色，省掉 4 次 f32 取整 + 钳位。
        let col = match flat_c {
            Some(c) => c,
            None if p.c == q.c => p.c,
            None => [
                lerp_u8(p.c[0], q.c[0], s),
                lerp_u8(p.c[1], q.c[1], s),
                lerp_u8(p.c[2], q.c[2], s),
                lerp_u8(p.c[3], q.c[3], s),
            ],
        };
        push_cross(&mut found, &mut left, &mut right, x, (u, v, x, col));
    }
    let (l, rr) = (left?, right?);
    Some(SpanHit {
        xl: l.2,
        ul: l.0,
        vl: l.1,
        cl: l.3,
        xr: rr.2,
        ur: rr.0,
        vr: rr.1,
        cr: rr.3,
    })
}

/// 逐行扫描，把覆盖到的像素写进 `buf`。
#[allow(clippy::too_many_arguments)]
fn raster_spans(
    buf: &mut [u8],
    stride: usize,
    r: Rect,
    tri: [&Vtx; 3],
    tex: Option<&Texture>,
    shift: Option<(f32, f32, bool)>,
    flat_c: Option<[u8; 4]>,
    flat_uv: Option<(f32, f32)>,
    grad: &mut GradCache,
) {
    let edges = [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])];
    // 常量纹素：uv 在三个顶点上一致（纯色网格、1×1 白纹理）时只采样一次。
    let texel_const = flat_uv.map(|(u, v)| match tex {
        Some(t) => t.sample(u, v),
        None => WHITE,
    });
    // 纹素与顶点色都恒定时，整段源色恒定，像素循环里只剩混合。
    let src_const = match (texel_const, flat_c) {
        (Some(t), Some(c)) => Some(mul4(t, c)),
        _ => None,
    };
    // 只有两种顶点色的三角形（纸背、色阶带这类「相邻两列同色」的网格）：
    // 整块三角的颜色恒为这对色的线性插值，权重是异色顶点的重心坐标——它在
    // (x, y) 上是仿射的，所以每行起点算一次、逐像素加个常量就能索引查表。
    let two_col = match (texel_const, flat_c) {
        (Some(WHITE), None) => two_color(tri).and_then(|(c0, c1, o)| {
            let (v1, v2) = (tri[(o + 1) % 3], tri[(o + 2) % 3]);
            let ex = v2.x - v1.x;
            let ey = v2.y - v1.y;
            let det = (tri[o].x - v1.x) * ey - (tri[o].y - v1.y) * ex;
            (det.abs() > 1e-6).then(|| TwoCol {
                c0,
                c1,
                x1: v1.x,
                y1: v1.y,
                wx: ey / det,
                wy: ex / det,
            })
        }),
        _ => None,
    };
    let x_lo = r.x as usize;
    let x_hi = r.right() as usize;

    // 恒定顶点色（纸背整体 tint）且三角形够大时才建查表：建表本身是 1024 次
    // `div255`，阴影带那种细条建表反而更亏。白 tint 一律走透传。
    let lut = match flat_c {
        Some(t) if t != WHITE && (r.w as usize) * (r.h as usize) >= 4096 => {
            Some(TintLut::new(t))
        }
        _ => None,
    };
    let top_flat = match (flat_c, lut.as_ref()) {
        (Some(_), Some(l)) => TintOp::Lut(l),
        (Some(t), None) if t == WHITE => TintOp::Identity,
        (Some(t), None) => TintOp::Mul(t),
        (None, _) => TintOp::Identity,
    };

    // 轴对齐映射有两种情形：
    // - 平移量是整像素：像素中心正好压在纹素中心，直接拷纹素（无重采样误差）；
    // - 平移量带小数：采样权重对整帧恒定，逐像素退化成「4 次取样 + 16 次整数乘加」，
    //   不必每像素再算一遍 uv 插值与浮点 floor/clamp。翻页动画就落在这条路上。
    //
    // 镜像映射同理，只是纹素索引随 x 递减（纸背的左右翻转）。
    let mirror = shift.map_or(false, |(_, _, m)| m);
    let int_shift = shift.map_or(true, |(ox, oy, _)| {
        (ox - round_i(ox) as f32).abs() < 0.01 && (oy - round_i(oy) as f32).abs() < 0.01
    });
    // 分数平移的采样参数：采样点取像素中心 `x + 0.5`，即纹素空间里的 `x - ox`
    // （见 `sample` 里减 0.5 的纹素中心口径）。x 是整数，所以整数部分恒为
    // `floor(-ox)`，小数部分对整帧恒定。镜像时纹素空间里是 `ox - x - 1`，
    // 同样只剩一个恒定的整数偏移与小数权重。
    let (fx0, wx, fy0, wy) = match shift {
        Some((ox, oy, m)) if !int_shift => {
            let ax = if m { ox - 1.0 } else { -ox };
            let bx = floor_i(ax);
            let ay = -oy;
            let by = floor_i(ay);
            (
                bx,
                ((ax - bx as f32) * 256.0) as u32,
                by,
                ((ay - by as f32) * 256.0) as u32,
            )
        }
        _ => (0, 0, 0, 0),
    };
    // 竖向 1:1 的三角形：`v` 与 y 同尺度且整像素对齐，横向上下一格纹素就是
    // 下一行。卷边带正是这种——只有 u 被压扁、v 一行都不动，所以竖向不必插值，
    // 逐像素只剩一次横向双线性（也顺带保住了字的上下清晰度）。
    let v_axis = tex.and_then(|tx| {
        let th = tx.h as f32;
        let oy = tri[0].y - tri[0].v * th;
        if (oy - round_i(oy) as f32).abs() > 0.01 {
            return None;
        }
        for v in tri {
            if (v.y - v.v * th - oy).abs() > 0.01 {
                return None;
            }
        }
        Some(round_i(oy))
    });
    let w00 = (256 - wx) * (256 - wy);
    let w10 = wx * (256 - wy);
    let w01 = (256 - wx) * wy;
    let w11 = wx * wy;
    // 整像素平移量在三角形内恒定，提前取整，别在逐行循环里反复调 `round`。
    let (oxr, oyr) = shift.map_or((0, 0), |(ox, oy, _)| (round_i(ox), round_i(oy)));
    // 纹素空间的整数基准：正向像素中心落在纹素 `x - ox` 处，镜像落在 `ox - x - 1` 处，
    // 两者都只差一个恒定的整数偏移，这里先算好。
    let ox_floor = shift.map_or(0, |(ox, _, _)| floor_i(ox));

    // 卷边带在竖折时两条边都是竖直线，于是每一行的 uv 区间完全相同。
    // 首像素的纹素坐标、步长、颜色权重都只依赖这个区间，行与行只在源行号上不同。
    // 命中缓存时逐行只剩取源行号 + 像素循环，省掉两次 f32→i64 与两次 f64 舍入
    // （`round` 是 libm 调用）；卷边带 20 个细长三角形各有近两千行、每行才几十
    // 像素，这笔固定开销原本占了卷边带大半时间。
    let mut span_cache: Option<SpanCache> = None;

    for y in r.y..r.bottom() {
        let Some(hit) = scan_row(edges, y as f32 + 0.5, flat_c) else {
            continue;
        };
        // 像素中心落在 [xl, xr) 才归本三角形（左闭右开）：
        // 共享边因此只被一侧画到，不会重复混合。
        // 先在 i32 空间夹进裁剪区再转 usize：交点落在裁剪区左侧时是负数，
        // 直接 `as usize` 会回绕成天文数字，`min` 也就形同虚设，整行都会被当成命中。
        let x_start = ceil_i(hit.xl - 0.5).clamp(x_lo as i32, x_hi as i32) as usize;
        let x_end = ceil_i(hit.xr - 0.5).clamp(x_lo as i32, x_hi as i32) as usize;
        if x_start >= x_end {
            continue;
        }
        let row = (y as usize - r.y as usize) * stride;
        let n_px = x_end - x_start;

        if let (Some(_), Some(t), Some(_)) = (shift, tex, flat_c) {
            bump(0, n_px);
            if mirror {
                // 镜像（纸背）：屏幕第 x 列取的是纹素 `floor(ox) - x`，索引随 x 递减。
                // 仍是等差数列，只是方向相反，所以照样能逐像素只做一次双线性，
                // 不必退回通用采样——纸背透过来的正文因此保持原样清晰。
                let max_x = t.w as i32 - 1;
                // 纵向两种情形口径不同：整像素走取整后的行号，分数平移用
                // `floor(-oy)` 加恒定权重（与正向完全一致，镜像只影响横向）。
                let y0 = if int_shift {
                    y as i32 - oyr
                } else {
                    y as i32 + fy0
                };
                let r0 = y0.clamp(0, t.h as i32 - 1) as usize * t.w;
                let r1 = if wy == 0 {
                    r0
                } else {
                    (y0 + 1).clamp(0, t.h as i32 - 1) as usize * t.w
                };
                let d0 = row + (x_start - x_lo) * 4;
                let d1 = row + (x_end - x_lo) * 4;
                let dst = &mut buf[d0..d1];
                // 像素中心 x + 0.5 镜像到 `ox - x - 0.5`，再按纹素中心口径减 0.5，
                // 落点就是纹素 `ox - x - 1`；整数基准因此比正向少一格。
                let i0_first = ox_floor - 1 - x_start as i32;
                if wx == 0 && wy == 0 {
                    // 整像素镜像：逐像素原样取一个纹素，连插值都省了。
                    // 索引递减，越界只出现在两头，中段用反向切片迭代，
                    // 省掉每像素一次 `clamp`（纸背近 50 万像素全走这条）。
                    let n = (x_end - x_start) as i32;
                    let lo = (i0_first - max_x).max(0).min(n);
                    let hi = (i0_first + 1).max(lo).min(n);
                    let (d_head, rest) = dst.split_at_mut(lo as usize * 4);
                    let (d_mid, d_tail) = rest.split_at_mut((hi - lo) as usize * 4);
                    for (i, d) in d_head.chunks_exact_mut(4).enumerate() {
                        let ix = (i0_first - i as i32).clamp(0, max_x) as usize;
                        blend_px(d, top_flat.apply(t.px[r0 + ix]));
                    }
                    if hi > lo {
                        let t_lo = (i0_first - (hi - 1)) as usize;
                        let t_hi = (i0_first - lo) as usize;
                        let src = &t.px[r0 + t_lo..=r0 + t_hi];
                        for (d, s) in d_mid.chunks_exact_mut(4).zip(src.iter().rev()) {
                            blend_px(d, top_flat.apply(*s));
                        }
                    }
                    for (i, d) in d_tail.chunks_exact_mut(4).enumerate() {
                        let ix = (i0_first - (hi + i as i32)).clamp(0, max_x) as usize;
                        blend_px(d, top_flat.apply(t.px[r0 + ix]));
                    }
                    continue;
                }
                // 分数镜像：索引递减，越界同样只出现在两头，中段直接切片迭代。
                let n = (x_end - x_start) as i32;
                let lo = (i0_first - max_x + 1).max(0).min(n);
                let hi = (i0_first + 1).max(lo).min(n);
                let (d_head, rest) = dst.split_at_mut(lo as usize * 4);
                let (d_mid, d_tail) = rest.split_at_mut((hi - lo) as usize * 4);
                for (i, d) in d_head.chunks_exact_mut(4).enumerate() {
                    let i0 = i0_first - i as i32;
                    let ix = i0.clamp(0, max_x) as usize;
                    let ix1 = (i0 + 1).clamp(0, max_x) as usize;
                    let a0 = lerp2(t.px[r0 + ix], t.px[r0 + ix1], wx);
                    let s = if wy == 0 {
                        a0
                    } else {
                        lerp2(
                            a0,
                            lerp2(t.px[r1 + ix], t.px[r1 + ix1], wx),
                            wy,
                        )
                    };
                    blend_px(d, top_flat.apply(s));
                }
                for (i, d) in d_mid.chunks_exact_mut(4).enumerate() {
                    let i0 = (i0_first - (lo + i as i32)) as usize;
                    let a0 = lerp2(t.px[r0 + i0], t.px[r0 + i0 + 1], wx);
                    let s = if wy == 0 {
                        a0
                    } else {
                        lerp2(a0, lerp2(t.px[r1 + i0], t.px[r1 + i0 + 1], wx), wy)
                    };
                    blend_px(d, top_flat.apply(s));
                }
                for (i, d) in d_tail.chunks_exact_mut(4).enumerate() {
                    let i0 = i0_first - (hi + i as i32);
                    let ix = i0.clamp(0, max_x) as usize;
                    let ix1 = (i0 + 1).clamp(0, max_x) as usize;
                    let a0 = lerp2(t.px[r0 + ix], t.px[r0 + ix1], wx);
                    let s = if wy == 0 {
                        a0
                    } else {
                        lerp2(
                            a0,
                            lerp2(t.px[r1 + ix], t.px[r1 + ix1], wx),
                            wy,
                        )
                    };
                    blend_px(d, top_flat.apply(s));
                }
                continue;
            }
            if int_shift {
                let ty = y as i32 - oyr;
                if ty >= 0 && (ty as usize) < t.h {
                    let tx_lo = (x_start as i32).max(oxr);
                    let tx_hi = (x_end as i32).min(oxr + t.w as i32);
                    if tx_lo < tx_hi {
                        let base = ty as usize * t.w;
                        let texels = &t.px[base + (tx_lo - oxr) as usize
                            ..base + (tx_hi - oxr) as usize];
                        let d0 = row + (tx_lo as usize - x_lo) * 4;
                        let d1 = row + (tx_hi as usize - x_lo) * 4;
                        blit_row(&mut buf[d0..d1], texels, top_flat, t.opaque);
                    }
                }
                continue;
            }
            // 分数平移：两行纹素按恒定权重做双线性，结果与逐像素浮点采样一致。
            let max_x = t.w as i32 - 1;
            let d0 = row + (x_start - x_lo) * 4;
            let d1 = row + (x_end - x_lo) * 4;
            let dst = &mut buf[d0..d1];
            // 翻页水平滑动时纵向是整像素（wy == 0）：只需单行纹素的水平插值，
            // 每像素从 16 次乘加降到 8 次。
            if wy == 0 {
                let yy = (y as i32 + fy0).clamp(0, t.h as i32 - 1) as usize;
                let trow = yy * t.w;
                let n = (x_end - x_start) as i32;
                let base = x_start as i32 + fx0;
                // 只有两端极少数像素需要钳位，中段纹素索引连续，
                // 直接切片 + windows(2) 迭代，省掉每像素两次 clamp。
                let lo = (-base).max(0).min(n);
                let hi = (max_x - base).min(n).max(lo);
                let head = lo as usize;
                let mid = (hi - lo) as usize;
                let (d_head, rest) = dst.split_at_mut(head * 4);
                for (i, d) in d_head.chunks_exact_mut(4).enumerate() {
                    let x0 = base + i as i32;
                    hblend(
                        d,
                        t.px[trow + x0.clamp(0, max_x) as usize],
                        t.px[trow + (x0 + 1).clamp(0, max_x) as usize],
                        wx,
                        top_flat,
                    );
                }
                let (d_mid, d_tail) = rest.split_at_mut(mid * 4);
                let tx = &t.px[trow + (base + lo) as usize..trow + (base + hi) as usize + 1];
                for (d, w) in d_mid.chunks_exact_mut(4).zip(tx.windows(2)) {
                    hblend(d, w[0], w[1], wx, top_flat);
                }
                for (i, d) in d_tail.chunks_exact_mut(4).enumerate() {
                    let x0 = base + (hi + i as i32);
                    hblend(
                        d,
                        t.px[trow + x0.clamp(0, max_x) as usize],
                        t.px[trow + (x0 + 1).clamp(0, max_x) as usize],
                        wx,
                        top_flat,
                    );
                }
                continue;
            }
            if wx == 0 {
                let y0 = y as i32 + fy0;
                let r0 = y0.clamp(0, t.h as i32 - 1) as usize * t.w;
                let r1 = (y0 + 1).clamp(0, t.h as i32 - 1) as usize * t.w;
                for (i, d) in dst.chunks_exact_mut(4).enumerate() {
                    let x0 = x_start as i32 + fx0 + i as i32;
                    let ix = x0.clamp(0, max_x) as usize;
                    let p0 = t.px[r0 + ix];
                    let p1 = t.px[r1 + ix];
                    let mut s = [0u8; 4];
                    for c in 0..4 {
                        let v = p0[c] as u32 * w00 + p1[c] as u32 * w01;
                        s[c] = ((v + 32768) >> 16) as u8;
                    }
                    blend_px(d, top_flat.apply(s));
                }
                continue;
            }
            let y0 = y as i32 + fy0;
            let y0c = y0.clamp(0, t.h as i32 - 1) as usize;
            let y1c = (y0 + 1).clamp(0, t.h as i32 - 1) as usize;
            let r0 = y0c * t.w;
            let r1 = y1c * t.w;
            for (i, d) in dst.chunks_exact_mut(4).enumerate() {
                let x0 = x_start as i32 + fx0 + i as i32;
                let ix0 = x0.clamp(0, max_x) as usize;
                let ix1 = (x0 + 1).clamp(0, max_x) as usize;
                let p00 = t.px[r0 + ix0];
                let p10 = t.px[r0 + ix1];
                let p01 = t.px[r1 + ix0];
                let p11 = t.px[r1 + ix1];
                let mut s = [0u8; 4];
                for c in 0..4 {
                    let v = p00[c] as u32 * w00
                        + p10[c] as u32 * w10
                        + p01[c] as u32 * w01
                        + p11[c] as u32 * w11;
                    s[c] = ((v + 32768) >> 16) as u8;
                }
                blend_px(d, top_flat.apply(s));
            }
            continue;
        }

        let d0 = row + (x_start - x_lo) * 4;
        let d1 = row + (x_end - x_lo) * 4;
        let dst = &mut buf[d0..d1];

        if let Some(src) = src_const {
            bump(4, n_px);
            for d in dst.chunks_exact_mut(4) {
                blend_px(d, src);
            }
            continue;
        }

        // 通用路径：沿 x 线性插值 uv 与颜色。
        let span = hit.xr - hit.xl;
        let inv = if span > 0.0 { 1.0 / span } else { 0.0 };
        // `du/dv` 是整条扫描线的 uv 跨度，**不能再乘 `inv`**：`t` 已经是归一化
        // 位置（每像素 +`inv`），再乘一次就把 uv 压成了原来的 1/span。
        // 缩小的封面、卷边带都是「uv 跨度 ≠ 像素跨度」，一旦双重归一化，
        // 每像素只走 1/span 个纹素，整张图会退化成左上角一小块被拉满屏——
        // 看上去就是一片乱码色条。
        let (du, dv) = (hit.ur - hit.ul, hit.vr - hit.vl);
        // 每像素的归一化位置是等差数列：起点算一次，之后逐像素加 `inv`。
        let mut t = (x_start as f32 + 0.5 - hit.xl) * inv;
        // 两端全透明（预乘后 RGB 也必为 0）：整条扫描线什么也不用画。
        if hit.cl[3] == 0 && hit.cr[3] == 0 {
            continue;
        }
        // 顶点色恒定（绝大多数网格只是整体一个 tint）时把颜色提到循环外，
        // 每像素就只剩一次纹理采样与混合；只有色阶网格（阴影带、纸背）
        // 才需要逐像素沿 x 插值。整条扫描线两端同色时同样可以提到循环外。
        let col_const = flat_c.or(if hit.cl == hit.cr { Some(hit.cl) } else { None });
        let same = [
            hit.cl[0] == hit.cr[0],
            hit.cl[1] == hit.cr[1],
            hit.cl[2] == hit.cr[2],
            hit.cl[3] == hit.cr[3],
        ];
        // 竖向 1:1、只有横向被压扁（卷边带）：逐像素一次横向双线性就够了。
        // 竖向不插值既省一半乘加，也让字在纵向保持像素对齐、不被糊掉。
        //
        // 竖向恒定性由 `v_axis` 保证（三个顶点的 v 都整像素对齐到 y），不必再判
        // `dv == 0.0`：左右交点的 v 是两条不同的边各自插值出来的，末位必然有差，
        // 精确等于 0 只在少数对称行成立——原先这个判断把卷边带大半扫描线打回
        // 二维逐像素采样，白白多花一倍以上的时间。
        if texel_const.is_none() {
            if let (Some(tx), Some(vax)) = (tex, v_axis) {
                let ty = y as i32 - vax;
                if ty >= 0 && (ty as usize) < tx.h {
                    bump(5, n_px);
                    let trow = ty as usize * tx.w;
                    let tw = tx.w as f32;
                    let max_x = tx.w as i32 - 1;
                    // 纹素坐标沿 x 是等差数列：起点算一次，逐像素只加一个 16.16 定点
                    // 步长，取整变成移位。原先是每像素一次 `floor`（libm 调用，约
                    // 40 周期）+ 一次 f32 乘法，卷边带 8 万像素光这一项就要 7ms。
                    let (f0, stepf, k0, kstep) = match &span_cache {
                        Some(c) if c.ul == hit.ul && c.ur == hit.ur => {
                            (c.f0, c.stepf, c.k0, c.kstep)
                        }
                        _ => {
                            // `.round()` 在 f64 上是 libm 调用，正值取整加 0.5 再截断即可。
                            let f0 = (((hit.ul + du * t) * tw - 0.5) * 65536.0) as i64;
                            let stepf = ((du as f64 * inv as f64 * tw as f64) * 65536.0 + 0.5) as i64;
                            let k0 = ((t * 255.0) * 65536.0) as i64;
                            let kstep = ((inv as f64 * 255.0) * 65536.0 + 0.5) as i64;
                            span_cache = Some(SpanCache {
                                ul: hit.ul,
                                ur: hit.ur,
                                f0,
                                stepf,
                                k0,
                                kstep,
                            });
                            (f0, stepf, k0, kstep)
                        }
                    };
                    let mut f = f0;
                    if col_const.is_some() {
                        for d in dst.chunks_exact_mut(4) {
                            let xi = (f >> 16) as i32;
                            let i0 = xi.clamp(0, max_x) as usize;
                            let i1 = (xi + 1).clamp(0, max_x) as usize;
                            let wx = ((f & 0xFFFF) >> 8) as u32;
                            hblend(d, tx.px[trow + i0], tx.px[trow + i1], wx, top_flat);
                            f += stepf;
                        }
                        continue;
                    }
                    // 卷曲段的自阴影让顶点色沿带子渐变（`cf` 从 0.1 到 1），
                    // 端点色因此每行都不同，`col_const` 拿不到。但颜色沿扫描线
                    // 仍是线性的，和纹理一样只差一个等差数列步长：逐像素做一次
                    // 定点插值即可，不必退回二维双线性采样（那条路每像素还要
                    // 在 v 方向插值并调两次 `floor`，是卷边带最贵的一项）。
                    //
                    // 权重同样走 16.16 定点累加：f32 版本每像素要多一次乘、
                    // 一次浮点转整，而这条链和取纹素坐标完全独立，用整数只是
                    // 把 1/65536 的量化误差带进颜色，肉眼不可见。
                    let (cl, cr) = (hit.cl, hit.cr);
                    let mut kf = k0;
                    for d in dst.chunks_exact_mut(4) {
                        let xi = (f >> 16) as i32;
                        let i0 = xi.clamp(0, max_x) as usize;
                        let i1 = (xi + 1).clamp(0, max_x) as usize;
                        let wx = ((f & 0xFFFF) >> 8) as u32;
                        let k = ((kf >> 16) as u32).min(255);
                        let c = [
                            lerp_u8_fixed(cl[0], cr[0], k),
                            lerp_u8_fixed(cl[1], cr[1], k),
                            lerp_u8_fixed(cl[2], cr[2], k),
                            lerp_u8_fixed(cl[3], cr[3], k),
                        ];
                        hblend(d, tx.px[trow + i0], tx.px[trow + i1], wx, TintOp::Mul(c));
                        f += stepf;
                        kf += kstep;
                    }
                    continue;
                }
            }
        }
        // 两色三角形（纸背、色阶带）：颜色 = 两种色的线性插值，查表索引就是
        // 异色顶点的重心坐标。这一步是纸背的关键：原来按扫描线端点色建键，
        // 纸背每行右端点色都被斜边插了个不同的值，键永远不命中；改成三角形级
        // 色对建键后，整帧只有 10 对色，纸背 45 万像素全部命中查表，
        // 每像素从 4 次逐通道插值（4 条 div255 依赖链）降到一次查表。
        if col_const.is_none() && texel_const == Some(WHITE) {
            if let Some(tc) = two_col {
                if let Some(h) = grad.get(tc.c0, tc.c1, (r.w * r.h) as f32) {
                    bump(1, n_px);
                    let yc = y as f32 + 0.5;
                    let mut w = (x_start as f32 + 0.5 - tc.x1) * tc.wx - (yc - tc.y1) * tc.wy;
                    let step = tc.wx;
                    let flip = h.flip;
                    let lut = &grad.lut[h.off..h.off + 256];
                    // 整表不透明（纸背前 8 档色阶都是 alpha=255）：没有 alpha
                    // 要混，一个像素就是一次查表 + 一次 4 字节覆盖。这里刻意
                    // 逐字节写而不是 `copy_from_slice`——后者对 4 字节切片会退化
                    // 成一次 memcpy 调用，纸背 36 万像素就是 36 万次函数调用。
                    if h.opaque {
                        for d in dst.chunks_exact_mut(4) {
                            let mut k = ((w * 255.0) as u32).min(255);
                            if flip {
                                k = 255 - k;
                            }
                            let v = lut[k as usize];
                            d[0] = v[0];
                            d[1] = v[1];
                            d[2] = v[2];
                            d[3] = v[3];
                            w += step;
                        }
                        continue;
                    }
                    // 纯黑渐变（阴影带、投影带、折痕暗带）：源色 RGB 恒为 0，
                    // 混合就是「目标按 (255 - a) 压暗」。省掉三个通道各自的
                    // 源色读取与加法，比通用 `blend_px` 少近一半指令。三条带
                    // 合计 50 多万像素，是整帧仅次于纸背的一块开销。
                    if h.black {
                        for d in dst.chunks_exact_mut(4) {
                            let mut k = ((w * 255.0) as u32).min(255);
                            if flip {
                                k = 255 - k;
                            }
                            let a = lut[k as usize][3];
                            if a != 0 {
                                let inv = 255 - a as u32;
                                d[0] = div255(d[0] as u32 * inv) as u8;
                                d[1] = div255(d[1] as u32 * inv) as u8;
                                d[2] = div255(d[2] as u32 * inv) as u8;
                                d[3] = (a as u32 + div255(d[3] as u32 * inv)) as u8;
                            }
                            w += step;
                        }
                        continue;
                    }
                    for d in dst.chunks_exact_mut(4) {
                        let mut k = ((w * 255.0) as u32).min(255);
                        if flip {
                            k = 255 - k;
                        }
                        blend_px(d, lut[k as usize]);
                        w += step;
                    }
                    continue;
                }
            }
            // 三色以上、但 RGB 恒定的色阶带（阴影带、投影带）：只剩 alpha 在变，
            // 不必为它建表，直接走「仅 alpha 插值」的快速路径。
            if !same[3] && same[..3] == [true; 3] {
                bump(2, n_px);
                let (r, g, b) = (hit.cl[0], hit.cl[1], hit.cl[2]);
                let (a0, a1) = (hit.cl[3], hit.cr[3]);
                for d in dst.chunks_exact_mut(4) {
                    let k = ((t * 255.0) as u32).min(255);
                    blend_px(d, [r, g, b, lerp_u8_fixed(a0, a1, k)]);
                    t += inv;
                }
                continue;
            }
        }
        for d in dst.chunks_exact_mut(4) {
            bump(3, 1);
            let texel = match texel_const {
                Some(p) => p,
                None => match tex {
                    Some(tx) => tx.sample(hit.ul + du * t, hit.vl + dv * t),
                    None => WHITE,
                },
            };
            let col = match col_const {
                Some(c) => c,
                None => {
                    // 权重取 0..=255 的定点数：逐通道整数乘加比 f32 插值省一半指令，
                    // 低端 ARM 上尤其明显。
                    let k = ((t * 255.0) as u32).min(255);
                    [
                        lerp_u8_fixed(hit.cl[0], hit.cr[0], k),
                        lerp_u8_fixed(hit.cl[1], hit.cr[1], k),
                        lerp_u8_fixed(hit.cl[2], hit.cr[2], k),
                        lerp_u8_fixed(hit.cl[3], hit.cr[3], k),
                    ]
                }
            };
            // 白纹素（字体图集的 (0,0)，所有无纹理网格的默认 uv）乘任何颜色
            // 都是原色，跳过 4 次 div255。
            let src = if col == WHITE {
                texel
            } else if texel == WHITE {
                col
            } else {
                mul4(texel, col)
            };
            blend_px(d, src);
            t += inv;
        }
    }
}

/// 「只有两种顶点色」的三角形的颜色场：`color = lerp(c0, c1, w)`，`w` 是异色
/// 顶点的重心坐标。`w` 在 (x, y) 上仿射，行内是等差数列，所以每行只需起点值
/// 与逐像素增量，查表索引就能直接由它算出来。
#[derive(Clone, Copy)]
struct TwoCol {
    c0: [u8; 4],
    c1: [u8; 4],
    x1: f32,
    y1: f32,
    wx: f32,
    wy: f32,
}

/// 三角形若恰好只有两种顶点色（纸背、色阶带这类「相邻两列同色」的网格），
/// 返回（共享色, 异色, 异色顶点下标）。
///
/// 这类三角形内的颜色恒为两种色的线性插值，整块三角只需一张 256 档表；
/// 三个顶点色各不相同（例如斜向色阶带三色渐变）时返回 None，照旧逐像素插值。
fn two_color(tri: [&Vtx; 3]) -> Option<([u8; 4], [u8; 4], usize)> {
    for o in 0..3 {
        let (i, j) = ((o + 1) % 3, (o + 2) % 3);
        if tri[i].c == tri[j].c && tri[o].c != tri[i].c {
            return Some((tri[i].c, tri[o].c, o));
        }
    }
    None
}

/// 判断三角形是不是「纹素与屏幕像素同尺度、轴对齐」的映射，返回纹素原点与是否镜像。
///
/// 条件：`u` 只随 x 变、`v` 只随 y 变（无旋转无错切），且纹素与像素是 1:1
/// （uv 覆盖整张纹理、纹理尺寸等于目标尺寸）。正文页画布就是整屏一张纹理，
/// 翻页动画是它的整像素平移，所以每帧都命中这里，不走通用采样。
///
/// 镜像（`u` 随 x 递减）是纸背那条：书页翻过来后看到的是同一张画布的左右翻转，
/// 屏幕上第 x 列取的是关于折痕对称的那一列。镜像同样是 1:1，逐像素只是换个
/// 递减的索引，不必退回双线性采样——纸背因此能保持正文的清晰度。
///
/// 返回的 `(ox, oy, mirror)` 允许带小数：小数部分就是恒定的重采样权重，
/// 整像素时退化成直接拷纹素。
fn axis_origin(tex: &Texture, a: &Vtx, b: &Vtx, c: &Vtx) -> Option<(f32, f32, bool)> {
    if tex.w == 0 || tex.h == 0 {
        return None;
    }
    let (tw, th) = (tex.w as f32, tex.h as f32);
    // 正向：屏幕像素 (x, y) 对应的纹素是 (x - ox, y - oy)；
    // 镜像：纹素是 (ox - x, y - oy)，两个原点的定义差一个符号。
    let oy = a.y - a.v * th;
    let ox_f = a.x - a.u * tw;
    let ox_m = a.x + a.u * tw;
    let (mut forward, mut mirror) = (true, true);
    for v in [b, c] {
        if (v.y - v.v * th - oy).abs() > 0.01 {
            return None;
        }
        if (v.x - v.u * tw - ox_f).abs() > 0.01 {
            forward = false;
        }
        if (v.x + v.u * tw - ox_m).abs() > 0.01 {
            mirror = false;
        }
    }
    if forward {
        Some((ox_f, oy, false))
    } else if mirror {
        Some((ox_m, oy, true))
    } else {
        None
    }
}

/// 把一行纹素写到目标（带可选 tint 乘法）。
///
/// `opaque` 为真时整行源像素覆盖目标，可以一次 memcpy；否则必须逐像素混合，
/// 否则半透明的页画布（翻页时压在底页上的那层）会把底页内容抹掉。
#[inline]
fn blit_row(dst: &mut [u8], src: &[[u8; 4]], top: TintOp, opaque: bool) {
    if opaque && matches!(top, TintOp::Identity) {
        // 整行一次 memcpy，而不是逐像素混合：1:1 路径下这一行就是原样搬过去。
        let n = src.len().min(dst.len() / 4);
        dst[..n * 4].copy_from_slice(&px_bytes(&src[..n]));
    } else if opaque && top.keeps_alpha() {
        // 不透明纹理 + 不透明 tint：结果仍是整像素覆盖，混合那一步的分支与写回
        // 可以并成一次直接写。这里同样逐字节写——对 4 字节切片用 `copy_from_slice`
        // 会被编成一次 `memcpy` 调用，纸背近 50 万像素就是 50 万次函数调用。
        for (d, s) in dst.chunks_exact_mut(4).zip(src) {
            let c = top.apply(*s);
            d[0] = c[0];
            d[1] = c[1];
            d[2] = c[2];
            d[3] = c[3];
        }
    } else {
        for (d, s) in dst.chunks_exact_mut(4).zip(src) {
            blend_px(d, top.apply(*s));
        }
    }
}

fn push_cross(
    found: &mut usize,
    left: &mut Option<(f32, f32, f32, [u8; 4])>,
    right: &mut Option<(f32, f32, f32, [u8; 4])>,
    x: f32,
    payload: (f32, f32, f32, [u8; 4]),
) {
    if *found == 0 {
        *left = Some(payload);
        *right = Some(payload);
        *found = 1;
    } else if *found == 1 {
        if let Some(l) = *left {
            if x < l.2 {
                *right = *left;
                *left = Some(payload);
            } else {
                *right = Some(payload);
            }
        }
        *found = 2;
    }
}

#[inline]
fn min_max3(a: f32, b: f32, c: f32) -> (f32, f32) {
    (a.min(b).min(c), a.max(b).max(c))
}

/// 向下取整（浮点 → 整数）。
///
/// 不用 `f32::floor`：默认 x86-64 目标只开 SSE2，`floor` 会被降级成一次
/// libm 的 `floorf` 调用（约 30~50 周期）。这条函数出现在逐像素的双线性采样
/// 与逐扫描线的跨度求交里，一帧要跑几十万次，换成「截断 + 负数修正」
/// （`cvttss2si` + 比较 + 减法）之后整帧能省下几毫秒。
#[inline]
fn floor_i(x: f32) -> i32 {
    let i = x as i32;
    i - (x < i as f32) as i32
}

/// 向上取整。理由同 [`floor_i`]（`f32::ceil` 同样会退化成 libm 调用）。
#[inline]
fn ceil_i(x: f32) -> i32 {
    let i = x as i32;
    i + (x > i as f32) as i32
}

/// 四舍五入到最近整数（半数远离 0）。`f32::round` 也是 libm 调用，
/// 这里每个三角形要判好几次对齐关系，换成整数比较省掉调用开销。
#[inline]
fn round_i(x: f32) -> i32 {
    let i = x as i32;
    let d = x - i as f32;
    i + (d >= 0.5) as i32 - (d <= -0.5) as i32
}

/// 按 0..=1 的浮点权重在 8 位色之间插值。
///
/// 走定点版本 [`lerp_u8_fixed`]：`(t * 255.0 + 0.5) as u32` 就是四舍五入到
/// 0..=255 的定点权重，省掉 `f32::round`（又是一次 libm 调用）。
#[inline]
fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    lerp_u8_fixed(a, b, ((t * 255.0 + 0.5) as u32).min(255))
}

/// 定点权重（0..=255）下的线性插值。用于扫描线内的逐像素颜色渐变：
/// 一条扫描线上颜色是线性的，权重从 0 走到 255，整数乘加比 f32 插值便宜一半。
#[inline]
fn lerp_u8_fixed(a: u8, b: u8, k: u32) -> u8 {
    div255(a as u32 * (255 - k) + b as u32 * k) as u8
}

const WHITE: [u8; 4] = [255, 255, 255, 255];

/// 临时探针：统计各像素分支各吃了多少像素，定位纸背/色阶带的真实路径。
#[cfg(test)]
mod stats {
    use std::cell::Cell;
    thread_local! {
        pub static HITS: [Cell<u64>; 10] = Default::default();
    }
    pub fn bump(slot: usize, px: usize) {
        HITS.with(|h| h[slot].set(h[slot].get() + px as u64));
    }
    pub fn take() -> [u64; 10] {
        HITS.with(|h| {
            let mut out = [0u64; 10];
            for (i, c) in h.iter().enumerate() {
                out[i] = c.get();
                c.set(0);
            }
            out
        })
    }
}
#[cfg(test)]
fn bump(slot: usize, px: usize) {
    stats::bump(slot, px);
}
#[cfg(not(test))]
fn bump(_slot: usize, _px: usize) {}


/// 色阶查表缓存的槽数。仿真翻页一帧里渐变的端点色组合只有个位数
/// （纸背 10 档色阶 = 10 对，三条色阶带各 1 对），16 槽足够覆盖且仍全部落在 L1。
const LUT_CAP: usize = 16;

/// 色阶网格的定点插值查表。
///
/// 阴影带、纸背这类渐变网格，一帧里有成百上千个三角形共用同样几对端点色：
/// 纸背的每一行都是同一组 10 档色阶，320 行就是 320 次重复。把每对端点的
/// 256 档插值结果算一次存下来，逐像素就只剩「查表 + 混合」，省掉 4 次逐通道
/// 插值与 4 条 `div255` 依赖链——纸背 60 万像素，这是整帧最大的一块逐像素开销。
///
/// 查表按 `k` 精确复现 [`lerp_u8_fixed`]，像素结果与逐像素插值逐位相同。
struct GradCache {
    ends: [([u8; 4], [u8; 4]); LUT_CAP],
    lut: Vec<[u8; 4]>,
    used: usize,
    /// 上一格命中的端点对与表偏移。同一格色阶的相邻扫描线端点色完全相同
    /// （顶点色沿 y 不变），这条单格备忘把每行的命中判定压成一次比较。
    last: Option<(([u8; 4], [u8; 4]), usize)>,
    /// 该表 256 档是否全部 alpha = 255。纸背这类不透明色阶据此绕开
    /// 逐像素的 alpha 分支，一次 4 字节读写就能落一个像素。
    opaque: [bool; LUT_CAP],
    /// 该表两端色是否都是纯黑（预乘后 RGB 恒为 0）。阴影带、投影带这类
    /// 「只有 alpha 在变的黑渐变」据此把混合简化成一次按比例压暗。
    black: [bool; LUT_CAP],
}

impl GradCache {
    fn new() -> Self {
        Self {
            ends: [([0; 4], [0; 4]); LUT_CAP],
            lut: vec![[0; 4]; LUT_CAP * 256],
            used: 0,
            last: None,
            opaque: [false; LUT_CAP],
            black: [false; LUT_CAP],
        }
    }

    fn clear(&mut self) {
        self.used = 0;
        self.last = None;
    }

    /// 取（必要时建）一对端点色的 256 档查表。
    ///
    /// 色对先按字典序归一化：`lerp(b, a, k) == lerp(a, b, 255 - k)` 逐位成立
    /// （两者都是 `div255(b*(255-k) + a*k)` 的同一算式），所以顺序相反的三角形
    /// （纸背相邻两片、色阶带的两半）能共用同一张表。不归一化的话纸背 20 片
    /// 三角形会占 20 个槽，直接顶爆缓存。
    ///
    /// `area` 是三角形包围盒的像素面积。建一张表要 256 档 × 4 通道插值
    /// （约 3000 条指令），比自己要画的像素还多时不划算；纸背整帧只有 10 对
    /// 端点色，建表一次能被几十片三角形复用。缓存满了也不再抢位，宁可回落到
    /// 逐像素插值，也不要每帧反复重建同一张表。
    #[inline]
    fn get(&mut self, a: [u8; 4], b: [u8; 4], area: f32) -> Option<LutHit> {
        let (want, flip) = if a <= b {
            ((a, b), false)
        } else {
            ((b, a), true)
        };
        if let Some((key, off)) = self.last {
            if key == want {
                bump(6, 1);
                let i = off / 256;
                return Some(LutHit {
                    off,
                    flip,
                    opaque: self.opaque[i],
                    black: self.black[i],
                });
            }
        }
        for i in 0..self.used {
            if self.ends[i] == want {
                let s = i * 256;
                self.last = Some((want, s));
                bump(7, 1);
                return Some(LutHit {
                    off: s,
                    flip,
                    opaque: self.opaque[i],
                    black: self.black[i],
                });
            }
        }
        if area < 64.0 {
            bump(8, 1);
            return None;
        }
        if self.used >= LUT_CAP {
            bump(9, 1);
            return None;
        }
        let i = self.used;
        self.ends[i] = want;
        let s = i * 256;
        for k in 0..256 {
            let k = k as u32;
            self.lut[s + k as usize] = [
                lerp_u8_fixed(want.0[0], want.1[0], k),
                lerp_u8_fixed(want.0[1], want.1[1], k),
                lerp_u8_fixed(want.0[2], want.1[2], k),
                lerp_u8_fixed(want.0[3], want.1[3], k),
            ];
        }
        // 两端 alpha 都是 255 时整张表都不透明（div255 在 k∈0..=255 上取不到
        // 更小的值），逐像素就可以直接覆盖，不必走 alpha 混合。
        self.opaque[i] = want.0[3] == 255 && want.1[3] == 255;
        // 两端 RGB 都是 0（预乘后的纯黑）时整张表 RGB 恒为 0：混合退化成
        // 「把目标按 (255 - a) 的比例压暗」，三个通道各省一次读源色与加法。
        self.black[i] = want.0[..3] == [0, 0, 0] && want.1[..3] == [0, 0, 0];
        self.used += 1;
        self.last = Some((want, s));
        Some(LutHit {
            off: s,
            flip,
            opaque: self.opaque[i],
            black: self.black[i],
        })
    }
}

/// 一次色阶查表的命中信息。
#[derive(Clone, Copy)]
struct LutHit {
    off: usize,
    flip: bool,
    opaque: bool,
    black: bool,
}

thread_local! {
    /// 每帧开头清空，只在帧内复用：渐变端点色是帧内概念，跨帧留着只会互相顶掉。
    static GRAD: std::cell::RefCell<GradCache> = std::cell::RefCell::new(GradCache::new());
}

/// `x / 255` 的整数近似，对 `x <= 65025` 精确等于 `round(x / 255)`。
/// 比逐通道走一次整数除法便宜得多（除法在低端 ARM 上要几十个周期）。
#[inline]
fn div255(x: u32) -> u32 {
    let t = x + 128;
    (t + (t >> 8)) >> 8
}

/// 两个预乘色相乘（对应 GL 里 `texture * vertex_color`）。
#[inline]
fn mul4(a: [u8; 4], b: [u8; 4]) -> [u8; 4] {
    [
        div255(a[0] as u32 * b[0] as u32) as u8,
        div255(a[1] as u32 * b[1] as u32) as u8,
        div255(a[2] as u32 * b[2] as u32) as u8,
        div255(a[3] as u32 * b[3] as u32) as u8,
    ]
}

/// 预乘源的 over 混合：`dst = src + dst * (1 - a)`。
/// 不透明源直接覆盖，全透明源直接跳过——这两类占了实际像素的绝大多数。
///
/// 不透明分支刻意逐字节写而不是 `copy_from_slice`：后者对 4 字节切片会退化
/// 成一次 `memcpy` 调用，整页 200 万像素就是 200 万次函数调用（实测 100ms）。
#[inline]
fn blend_px(dst: &mut [u8], src: [u8; 4]) {
    match src[3] {
        255 => {
            dst[0] = src[0];
            dst[1] = src[1];
            dst[2] = src[2];
            dst[3] = src[3];
        }
        0 => {}
        a => {
            let inv = 255 - a as u32;
            for i in 0..4 {
                // 预乘色保证 src[i] <= a，结果不会溢出 255。
                dst[i] = (src[i] as u32 + div255(dst[i] as u32 * inv)) as u8;
            }
        }
    }
}

/// 两个预乘色按 `w/256` 权重插值（横向、纵向共用一套）。
#[inline]
fn lerp2(p0: [u8; 4], p1: [u8; 4], w: u32) -> [u8; 4] {
    let inv = 256 - w;
    [
        ((p0[0] as u32 * inv + p1[0] as u32 * w + 128) >> 8) as u8,
        ((p0[1] as u32 * inv + p1[1] as u32 * w + 128) >> 8) as u8,
        ((p0[2] as u32 * inv + p1[2] as u32 * w + 128) >> 8) as u8,
        ((p0[3] as u32 * inv + p1[3] as u32 * w + 128) >> 8) as u8,
    ]
}

/// 竖向恒定的三角形里，逐行复用的首像素纹素坐标与步长（见 `span_cache`）。
struct SpanCache {
    ul: f32,
    ur: f32,
    f0: i64,
    stepf: i64,
    k0: i64,
    kstep: i64,
}

/// 恒定顶点色下 `texel * tint` 的查表版。
///
/// `mul4` 每像素要做 4 次 `div255`（约 16 条整数指令），而 tint 在一个三角形内
/// 恒定——纸背镜像区一帧近 90 万像素，光这一项就占了几毫秒。按通道各建一张
/// 256 档表后逐像素只剩 4 次查表，值与 `mul4` 完全一致（用的是同一个 `div255`），
/// 不改变任何像素输出。
struct TintLut {
    ch: [[u8; 256]; 4],
}

impl TintLut {
    fn new(t: [u8; 4]) -> Self {
        let mut ch = [[0u8; 256]; 4];
        for c in 0..4 {
            for (x, slot) in ch[c].iter_mut().enumerate() {
                *slot = div255(x as u32 * t[c] as u32) as u8;
            }
        }
        Self { ch }
    }

    #[inline(always)]
    fn apply(&self, p: [u8; 4]) -> [u8; 4] {
        // 索引由 u8 转来，恒小于 256，边界检查会被消掉。
        [
            self.ch[0][p[0] as usize],
            self.ch[1][p[1] as usize],
            self.ch[2][p[2] as usize],
            self.ch[3][p[3] as usize],
        ]
    }
}

/// 一次 tint 乘法的三种形态：白 tint 直接透传、恒定色查表、逐像素变色才逐通道乘。
#[derive(Clone, Copy)]
enum TintOp<'a> {
    Identity,
    Mul([u8; 4]),
    Lut(&'a TintLut),
}

impl TintOp<'_> {
    #[inline(always)]
    fn apply(self, p: [u8; 4]) -> [u8; 4] {
        match self {
            TintOp::Identity => p,
            TintOp::Mul(t) => mul4(p, t),
            TintOp::Lut(l) => l.apply(p),
        }
    }

    /// tint 是否保留满 alpha：此时不透明纹理乘完仍是不透明，可整像素覆盖。
    #[inline(always)]
    fn keeps_alpha(self) -> bool {
        match self {
            TintOp::Identity => true,
            TintOp::Mul(t) => t[3] == 255,
            // 查表的 alpha 通道就是 `div255(255 * t[3]) == t[3]`。
            TintOp::Lut(l) => l.ch[3][255] == 255,
        }
    }
}

/// 水平方向两纹素按 `wx/256` 权重插值后混合进目标像素。
/// 权重已归一化到 8 位（双线性公式里纵向权重为 256 时的等价形式）。
#[inline]
fn hblend(d: &mut [u8], p0: [u8; 4], p1: [u8; 4], wx: u32, top: TintOp) {
    let inv = 256 - wx;
    let mut s = [0u8; 4];
    for c in 0..4 {
        s[c] = ((p0[c] as u32 * inv + p1[c] as u32 * wx + 128) >> 8) as u8;
    }
    blend_px(d, top.apply(s));
}

/// 像素数组的字节视图。`[u8; 4]` 与 4 个连续 `u8` 布局完全一致，
/// 转换只放宽对齐要求，长度按 4 倍换算。
#[inline]
fn px_bytes(src: &[[u8; 4]]) -> &[u8] {
    // SAFETY: `[u8; 4]` 无填充、按 1 字节对齐，`src.as_ptr()` 有效且指向
    // `src.len() * 4` 个连续初始化字节；返回切片的生命周期受入参约束。
    unsafe { std::slice::from_raw_parts(src.as_ptr().cast::<u8>(), src.len() * 4) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::epaint::textures::TextureOptions;
    use egui::epaint::Vertex;
    use egui::Color32;

    fn solid_mesh(rect: egui::Rect, color: Color32) -> Mesh {
        let mut mesh = Mesh::default();
        mesh.texture_id = TextureId::Managed(99);
        for (pos, uv) in [
            (rect.left_top(), egui::pos2(0.0, 0.0)),
            (rect.right_top(), egui::pos2(1.0, 0.0)),
            (rect.right_bottom(), egui::pos2(1.0, 1.0)),
            (rect.left_bottom(), egui::pos2(0.0, 1.0)),
        ] {
            mesh.vertices.push(Vertex {
                pos,
                uv,
                color,
            });
        }
        mesh.indices = vec![0, 1, 2, 0, 2, 3];
        mesh
    }

    fn prim(mesh: Mesh, clip: egui::Rect) -> ClippedPrimitive {
        ClippedPrimitive {
            clip_rect: clip,
            primitive: Primitive::Mesh(mesh),
        }
    }

    #[test]
    fn opaque_quad_fills_pixels() {
        let mut s = CpuSurface::new(8, 8);
        let m = solid_mesh(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(4.0, 4.0)), Color32::RED);
        let prims = [prim(m, egui::Rect::EVERYTHING)];
        let r = raster_frame(&mut s, &prims, &TextureStore::new(), 1.0, None).unwrap();
        assert_eq!(r, Rect::new(0, 0, 4, 4));
        assert_eq!(&s.pixels()[0..4], &[255, 0, 0, 255]);
        assert_eq!(&s.pixels()[(3 * 8 + 3) * 4..(3 * 8 + 3) * 4 + 4], &[255, 0, 0, 255]);
        // 四边形之外不能被动到。
        assert_eq!(&s.pixels()[(4 * 8 + 4) * 4..(4 * 8 + 4) * 4 + 4], &[0, 0, 0, 0]);
    }

    #[test]
    fn half_transparent_blends_over_dst() {
        let mut s = CpuSurface::new(4, 4);
        s.fill([0, 0, 255, 255]);
        // 50% 白：预乘色 (128,128,128,128)。
        let c = Color32::from_rgba_premultiplied(128, 128, 128, 128);
        let m = solid_mesh(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(2.0, 2.0)), c);
        let prims = [prim(m, egui::Rect::EVERYTHING)];
        raster_frame(&mut s, &prims, &TextureStore::new(), 1.0, None);
        let p = &s.pixels()[0..4];
        // 128 + 0*(127/255) = 128（红），蓝 = 128 + 255*(127/255) ≈ 255。
        assert_eq!(p[0], 128);
        assert_eq!(p[2], 255);
    }

    #[test]
    fn adjacent_triangles_do_not_double_blend() {
        // 两个共享对角边的半透明三角形组成正方形：接缝处若重复混合会更深。
        let mut s = CpuSurface::new(8, 8);
        let mut m = Mesh::default();
        m.texture_id = TextureId::Managed(99);
        let c = Color32::from_rgba_premultiplied(64, 64, 64, 64);
        for (x, y) in [(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0)] {
            m.vertices.push(Vertex {
                pos: egui::pos2(x, y),
                uv: egui::pos2(0.0, 0.0),
                color: c,
            });
        }
        m.indices = vec![0, 1, 2, 0, 2, 3];
        let prims = [prim(m, egui::Rect::EVERYTHING)];
        raster_frame(&mut s, &prims, &TextureStore::new(), 1.0, None);
        // 全正方形内所有像素必须完全一致（不能有接缝）。
        let first = s.pixels()[0..4].to_vec();
        for y in 0..4usize {
            for x in 0..4usize {
                let o = (y * 8 + x) * 4;
                assert_eq!(s.pixels()[o..o + 4], first[..], "像素 ({x},{y}) 与首个像素不一致");
            }
        }
    }

    #[test]
    fn clip_rect_limits_drawing() {
        let mut s = CpuSurface::new(8, 8);
        let m = solid_mesh(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(8.0, 8.0)), Color32::RED);
        let clip = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(4.0, 4.0));
        let prims = [prim(m, clip)];
        let r = raster_frame(&mut s, &prims, &TextureStore::new(), 1.0, None).unwrap();
        assert_eq!(r, Rect::new(0, 0, 4, 4));
        assert_eq!(&s.pixels()[(5 * 8 + 5) * 4..(5 * 8 + 5) * 4 + 4], &[0, 0, 0, 0]);
    }

    #[test]
    fn dirty_region_skips_far_triangles() {
        let mut s = CpuSurface::new(16, 16);
        let m = solid_mesh(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(4.0, 4.0)), Color32::RED);
        let prims = [prim(m, egui::Rect::EVERYTHING)];
        let r = raster_frame(&mut s, &prims, &TextureStore::new(), 1.0, Some(Rect::new(8, 8, 4, 4)));
        assert_eq!(r, None, "三角形与脏区不相交时不该有任何绘制");
        assert_eq!(&s.pixels()[0..4], &[0, 0, 0, 0]);
    }

    #[test]
    fn ppp_scales_logical_points() {
        let mut s = CpuSurface::new(16, 16);
        let m = solid_mesh(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(2.0, 2.0)), Color32::RED);
        let prims = [prim(m, egui::Rect::EVERYTHING)];
        let r = raster_frame(&mut s, &prims, &TextureStore::new(), 2.0, None).unwrap();
        assert_eq!(r, Rect::new(0, 0, 4, 4));
        assert_eq!(&s.pixels()[(3 * 16 + 3) * 4..(3 * 16 + 3) * 4 + 4], &[255, 0, 0, 255]);
    }

    #[test]
    fn texture_is_sampled() {
        let mut store = TextureStore::new();
        let id = TextureId::Managed(7);
        let mut img = egui::ColorImage::filled([2, 2], Color32::BLACK);
        img[(0, 0)] = Color32::from_rgba_premultiplied(255, 0, 0, 255);
        img[(1, 1)] = Color32::from_rgba_premultiplied(0, 0, 255, 255);
        let mut d = TexturesDelta::default();
        d.push(
            id,
            egui::epaint::ImageDelta::full(
                ImageData::Color(std::sync::Arc::new(img)),
                TextureOptions::LINEAR,
            ),
        );
        store.apply(&mut d);
        let tex = store.get(id).unwrap();
        assert_eq!(tex.w, 2);
        assert_eq!(tex.px[0], [255, 0, 0, 255]);
        assert_eq!(tex.px[3], [0, 0, 255, 255]);

        // 2x2 纹理铺满 4x4 四边形：左上角应偏红，右下角应偏蓝。
        let mut s = CpuSurface::new(8, 8);
        let mut m = solid_mesh(
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(4.0, 4.0)),
            Color32::WHITE,
        );
        m.texture_id = id;
        let prims = [prim(m, egui::Rect::EVERYTHING)];
        raster_frame(&mut s, &prims, &store, 1.0, None);
        let tl = &s.pixels()[0..4];
        let br = &s.pixels()[(3 * 8 + 3) * 4..(3 * 8 + 3) * 4 + 4];
        assert!(tl[0] > tl[2], "左上应偏红: {tl:?}");
        assert!(br[2] > br[0], "右下应偏蓝: {br:?}");
    }

    #[test]
    fn patch_delta_updates_sub_region() {
        let mut store = TextureStore::new();
        let id = TextureId::Managed(3);
        let base = egui::ColorImage::filled([4, 4], Color32::BLACK);
        let mut d = TexturesDelta::default();
        d.push(
            id,
            egui::epaint::ImageDelta::full(
                ImageData::Color(std::sync::Arc::new(base)),
                TextureOptions::LINEAR,
            ),
        );
        store.apply(&mut d);
        assert_eq!(store.get(id).unwrap().px[0], [0, 0, 0, 255]);

        let patch = egui::ColorImage::filled([2, 2], Color32::RED);
        let mut d2 = TexturesDelta::default();
        d2.push(
            id,
            egui::epaint::ImageDelta {
                image: ImageData::Color(std::sync::Arc::new(patch)),
                options: TextureOptions::LINEAR,
                pos: Some([1, 1]),
            },
        );
        store.apply(&mut d2);
        let tex = store.get(id).unwrap();
        assert_eq!(tex.w, 4);
        assert_eq!(tex.px[1 * 4 + 1], [255, 0, 0, 255]);
        assert_eq!(tex.px[0], [0, 0, 0, 255], "补丁之外不能被动");
    }

    #[test]
    fn free_removes_texture() {
        let mut store = TextureStore::new();
        let id = TextureId::Managed(5);
        let mut d = TexturesDelta::default();
        d.push(
            id,
            egui::epaint::ImageDelta::full(
                ImageData::Color(std::sync::Arc::new(egui::ColorImage::filled(
                    [1, 1],
                    Color32::WHITE,
                ))),
                TextureOptions::LINEAR,
            ),
        );
        store.apply(&mut d);
        assert!(store.get(id).is_some());
        let mut d2 = TexturesDelta::default();
        d2.free.insert(id);
        store.apply(&mut d2);
        assert!(store.get(id).is_none());
    }

    fn gradient_texture(store: &mut TextureStore) -> TextureId {
        let id = TextureId::Managed(11);
        let mut img = egui::ColorImage::filled([4, 4], Color32::BLACK);
        for y in 0..4 {
            for x in 0..4 {
                let v = (x * 20 + y * 5) as u8;
                img[(x, y)] = Color32::from_rgba_premultiplied(v, 255 - v, 128, 255);
            }
        }
        let mut d = TexturesDelta::default();
        d.push(
            id,
            egui::epaint::ImageDelta::full(
                ImageData::Color(std::sync::Arc::new(img)),
                TextureOptions::LINEAR,
            ),
        );
        store.apply(&mut d);
        id
    }

    fn tex_quad(id: TextureId, dx: f32, dy: f32, side: f32) -> Mesh {
        tex_quad_wh(id, dx, dy, side, side)
    }

    fn tex_quad_wh(id: TextureId, dx: f32, dy: f32, w: f32, h: f32) -> Mesh {
        let mut m = Mesh::default();
        m.texture_id = id;
        for (pos, uv) in [
            (egui::pos2(dx, dy), egui::pos2(0.0, 0.0)),
            (egui::pos2(dx + w, dy), egui::pos2(1.0, 0.0)),
            (egui::pos2(dx + w, dy + h), egui::pos2(1.0, 1.0)),
            (egui::pos2(dx, dy + h), egui::pos2(0.0, 1.0)),
        ] {
            m.vertices.push(Vertex {
                pos,
                uv,
                color: Color32::WHITE,
            });
        }
        m.indices = vec![0, 1, 2, 0, 2, 3];
        m
    }

    /// 仿真翻页的「当前页」网格：按竖折痕截断纹理（与 `ui::paint_flip`
    /// 同一套构造）。折痕是一条整页高度一致的竖线，所以整块几何就是两个三角形，
    /// 不需要逐行细分。折痕那一侧不外扩半像素，映射才是轴对齐的 1:1 平移。
    fn fold_page_mesh(
        id: TextureId,
        rect: egui::Rect,
        dir: i8,
        prog: f32,
        tint: Color32,
    ) -> Mesh {
        let mut m = Mesh {
            texture_id: id,
            ..Default::default()
        };
        let w = rect.width();
        let p = prog.clamp(0.0, 1.0);
        let fold = if dir > 0 {
            rect.right() - p * w
        } else {
            rect.left() + p * w
        };
        let xn = ((fold - rect.left()) / w).clamp(0.0, 1.0);
        let (x0, x1, u0, u1) = if dir > 0 {
            (rect.left(), fold, 0.0, xn)
        } else {
            (fold, rect.right(), xn, 1.0)
        };
        for (y, v) in [(rect.top(), 0.0f32), (rect.bottom(), 1.0f32)] {
            m.vertices.push(Vertex {
                pos: egui::pos2(x0, y),
                uv: egui::pos2(u0, v),
                color: tint,
            });
            m.vertices.push(Vertex {
                pos: egui::pos2(x1, y),
                uv: egui::pos2(u1, v),
                color: tint,
            });
        }
        m.indices.extend_from_slice(&[0, 1, 2, 1, 3, 2]);
        m
    }

    #[test]
    fn curl_page_mesh_blits_without_resampling() {
        // 仿真翻页的当前页是「按折痕逐行截断的 1:1 平移」：折痕外侧不画，
        // 内侧必须是原样纹素（不能有双线性采样的模糊/位移）。
        let mut store = TextureStore::new();
        let id = gradient_texture(&mut store);
        let tex = store.get(id).unwrap().px.clone();
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(4.0, 4.0));

        for dir in [1i8, -1] {
            let mut s = CpuSurface::new(4, 4);
            s.fill([0, 0, 0, 0]);
            let m = fold_page_mesh(id, rect, dir, 0.5, Color32::WHITE);
            let prims = [prim(m, egui::Rect::EVERYTHING)];
            raster_frame(&mut s, &prims, &store, 1.0, None);
            for y in 0..4usize {
                for x in 0..4usize {
                    let o = (y * 4 + x) * 4;
                    let want = if (dir > 0 && x < 2) || (dir < 0 && x >= 2) {
                        tex[y * 4 + x]
                    } else {
                        [0, 0, 0, 0]
                    };
                    assert_eq!(s.pixels()[o..o + 4], want, "dir={dir} 像素 ({x},{y})");
                }
            }
        }
    }

    /// 仿真翻页的「纸背」网格：当前页关于竖折痕的左右镜像（与 `ui::paint_flip`
    /// 同一套构造）。纸背是实心纸面，靠恒定不透明 tint 覆盖，映射是纯镜像。
    fn back_mirror_mesh(
        id: TextureId,
        rect: egui::Rect,
        dir: i8,
        fold: f32,
        cw: f32,
        tint: Color32,
    ) -> Mesh {
        let mut m = Mesh {
            texture_id: id,
            ..Default::default()
        };
        let w = rect.width();
        let out = dir as f32;
        let u_fold = (fold - rect.left()) / w;
        let u_out = u_fold - out * cw / w;
        let xe = fold + out * cw;
        for (x, u) in [(fold, u_fold), (xe, u_out)] {
            m.vertices.push(Vertex {
                pos: egui::pos2(x, rect.top()),
                uv: egui::pos2(u, 0.0),
                color: tint,
            });
            m.vertices.push(Vertex {
                pos: egui::pos2(x, rect.bottom()),
                uv: egui::pos2(u, 1.0),
                color: tint,
            });
        }
        m.indices.extend_from_slice(&[0, 1, 2, 1, 3, 2]);
        m
    }

    #[test]
    fn back_mirror_mesh_reflects_texels() {
        // 纸背是当前页关于折痕的镜像：屏幕第 x 列取的是纹素 `ox - x - 1`
        // （`ox` 是镜像原点的屏幕坐标）。整像素镜像必须一纹素不差，分数镜像
        // 必须与「按镜像 uv 采样」的结果一致，否则纸背上的字会错位、糊掉。
        let mut store = TextureStore::new();
        let id = gradient_texture(&mut store);
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(4.0, 4.0));
        let w = rect.width();
        let cw = 2.0;
        for dir in [1i8, -1] {
            for fold in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
                let mut s = CpuSurface::new(4, 4);
                s.fill([0, 0, 0, 0]);
                let m = back_mirror_mesh(id, rect, dir, fold, cw, Color32::WHITE);
                let prims = [prim(m, egui::Rect::EVERYTHING)];
                raster_frame(&mut s, &prims, &store, 1.0, None);
                let tex = store.get(id).unwrap();
                let oxm = 2.0 * fold - rect.left();
                for y in 0..4usize {
                    for x in 0..4usize {
                        let xc = x as f32 + 0.5;
                        let inside = if dir > 0 {
                            xc >= fold && xc < fold + cw
                        } else {
                            xc >= fold - cw && xc < fold
                        };
                        let o = (y * 4 + x) * 4;
                        let got = &s.pixels()[o..o + 4];
                        if !inside {
                            assert_eq!(
                                got, [0, 0, 0, 0],
                                "dir={dir} fold={fold} 像素 ({x},{y}) 在纸背外，不该被画到"
                            );
                            continue;
                        }
                        let u = (oxm - xc) / w;
                        let v = (y as f32 + 0.5) / w;
                        let want = tex.sample(u, v);
                        for c in 0..4 {
                            assert!(
                                (got[c] as i32 - want[c] as i32).abs() <= 1,
                                "dir={dir} fold={fold} 像素 ({x},{y}) 通道 {c}: got {got:?} want {want:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn integer_shift_copies_texels_verbatim() {
        // 整数平移命中「按行拷纹素」：输出必须与纹理逐纹素完全一致，不能有采样误差。
        let mut store = TextureStore::new();
        let id = gradient_texture(&mut store);
        let mut s = CpuSurface::new(8, 8);
        let prims = [prim(tex_quad(id, 2.0, 1.0, 4.0), egui::Rect::EVERYTHING)];
        raster_frame(&mut s, &prims, &store, 1.0, None);
        let tex = store.get(id).unwrap();
        for y in 0..4usize {
            for x in 0..4usize {
                let o = ((y + 1) * 8 + x + 2) * 4;
                assert_eq!(s.pixels()[o..o + 4], tex.px[y * 4 + x], "纹素 ({x},{y})");
            }
        }
    }

    #[test]
    fn clipped_neighbor_quad_keeps_one_to_one() {
        // 邻页只铺露出来的那一段：裁剪后的四边形必须仍是 1:1 平移（逐纹素拷），
        // 裁剪区左侧一个像素都不许画——那一块由当前页与不透明的纸背覆盖。
        let mut store = TextureStore::new();
        let id = gradient_texture(&mut store);
        let mut s = CpuSurface::new(4, 4);
        let mut m = Mesh {
            texture_id: id,
            ..Default::default()
        };
        for (x, y, v) in [(2.0, 0.0, 0.0), (4.0, 0.0, 0.0), (2.0, 4.0, 1.0), (4.0, 4.0, 1.0)] {
            m.vertices.push(Vertex {
                pos: egui::pos2(x, y),
                uv: egui::pos2(x / 4.0, v),
                color: Color32::WHITE,
            });
        }
        m.indices.extend_from_slice(&[0, 1, 2, 1, 3, 2]);
        let prims = [prim(m, egui::Rect::EVERYTHING)];
        raster_frame(&mut s, &prims, &store, 1.0, None);
        let tex = store.get(id).unwrap();
        for y in 0..4usize {
            for x in 0..4usize {
                let o = (y * 4 + x) * 4;
                let got = &s.pixels()[o..o + 4];
                if x < 2 {
                    assert_eq!(got, [0, 0, 0, 0], "裁剪区左侧 ({x},{y}) 不该被画");
                } else {
                    assert_eq!(got, tex.px[y * 4 + x], "纹素 ({x},{y})");
                }
            }
        }
    }

    /// 一张 64×64 的横向渐变纹理，r 通道直接编码纹素 x 坐标。
    fn ramp_texture(store: &mut TextureStore) -> TextureId {
        let n = 64usize;
        let id = TextureId::Managed(78);
        let mut img = egui::ColorImage::filled([n, n], Color32::BLACK);
        for y in 0..n {
            for x in 0..n {
                img[(x, y)] = Color32::from_rgb((x * 4) as u8, (y * 4) as u8, 128);
            }
        }
        let mut d = TexturesDelta::default();
        d.push(
            id,
            egui::epaint::ImageDelta::full(
                ImageData::Color(std::sync::Arc::new(img)),
                TextureOptions::LINEAR,
            ),
        );
        store.apply(&mut d);
        id
    }

    /// 把 `uv` 随屏幕位置线性变化的四边形逐像素与 `Texture::sample` 对照。
    ///
    /// 这条是「缩放贴图」的总闸：封面缩略图（64→16 的 4 倍缩小）和卷边带
    /// （横向 1.45 倍压扁）都靠它。曾经 `du/dv` 与 `t` 各自归一化了一次，
    /// uv 每像素只走 1/span 个纹素，整张图塌成左上角一小块被拉满，
    /// 观感就是一片乱码色条；下面两个用例分别钉住这两条路径。
    fn assert_quad_matches_reference(
        w: f32,
        h: f32,
        u0: f32,
        u1: f32,
        v0: f32,
        v1: f32,
    ) {
        let mut store = TextureStore::new();
        let id = ramp_texture(&mut store);
        let mut m = Mesh {
            texture_id: id,
            ..Default::default()
        };
        for (pos, uv) in [
            (egui::pos2(0.0, 0.0), egui::pos2(u0, v0)),
            (egui::pos2(w, 0.0), egui::pos2(u1, v0)),
            (egui::pos2(w, h), egui::pos2(u1, v1)),
            (egui::pos2(0.0, h), egui::pos2(u0, v1)),
        ] {
            m.vertices.push(Vertex {
                pos,
                uv,
                color: Color32::WHITE,
            });
        }
        m.indices = vec![0, 1, 2, 0, 2, 3];
        let mut s = CpuSurface::new(w as u32, h as u32);
        let prims = [prim(m, egui::Rect::EVERYTHING)];
        raster_frame(&mut s, &prims, &store, 1.0, None);
        let tex = store.get(id).unwrap();
        for y in 0..h as usize {
            for x in 0..w as usize {
                let u = u0 + (x as f32 + 0.5) / w * (u1 - u0);
                let v = v0 + (y as f32 + 0.5) / h * (v1 - v0);
                let want = tex.sample(u, v);
                let o = (y * w as usize + x) * 4;
                for c in 0..3 {
                    let got = s.pixels()[o + c] as i32;
                    assert!(
                        (got - want[c] as i32).abs() <= 2,
                        "像素 ({x},{y}) 通道 {c}: 得到 {got}，参考 {}（uv={u},{v}）",
                        want[c]
                    );
                }
            }
        }
    }

    #[test]
    fn downscaled_quad_samples_correct_uv() {
        assert_quad_matches_reference(16.0, 16.0, 0.0, 1.0, 0.0, 1.0);
    }

    #[test]
    fn upscaled_quad_samples_correct_uv() {
        assert_quad_matches_reference(64.0, 64.0, 0.0, 0.25, 0.0, 0.25);
    }

    /// 卷边带：竖向 1:1 整像素对齐（`v_axis` 快路径），横向被压扁 1.45 倍。
    #[test]
    fn compressed_band_samples_correct_uv() {
        assert_quad_matches_reference(32.0, 32.0, 0.2, 0.2 + 0.1 * 1.45, 0.0, 0.5);
    }

    #[test]
    fn fractional_shift_matches_bilinear_reference() {
        // 分数平移走恒定权重的整数采样，结果应与逐像素浮点双线性采样一致（±1 舍入）。
        let mut store = TextureStore::new();
        let id = gradient_texture(&mut store);
        let (dx, dy) = (1.5f32, 0.75f32);
        let mut s = CpuSurface::new(8, 8);
        let prims = [prim(tex_quad(id, dx, dy, 4.0), egui::Rect::EVERYTHING)];
        raster_frame(&mut s, &prims, &store, 1.0, None);
        let tex = store.get(id).unwrap();
        // 只比严格落在纹理内部的像素：边缘像素的索引钳位两种实现口径不同。
        for y in 1..=3usize {
            for x in 2..=4usize {
                let u = (x as f32 + 0.5 - dx) / 4.0;
                let v = (y as f32 + 0.5 - dy) / 4.0;
                let want = tex.sample(u, v);
                let o = (y * 8 + x) * 4;
                let got = &s.pixels()[o..o + 4];
                for c in 0..4 {
                    assert!(
                        (got[c] as i32 - want[c] as i32).abs() <= 1,
                        "像素 ({x},{y}) 通道 {c}: got {:?} want {:?}",
                        got,
                        want
                    );
                }
            }
        }
    }

    #[test]
    fn translucent_texture_blends_in_one_to_one_path() {
        // 1:1 整像素路径可以整行 memcpy，但仅限不透明纹理；半透明纹理（翻页时
        // 压在底页上的那层）必须仍然混合，否则底页内容会被抹掉。
        let mut store = TextureStore::new();
        let id = TextureId::Managed(31);
        let img = egui::ColorImage::filled([2, 2], Color32::from_rgba_premultiplied(128, 0, 0, 128));
        let mut d = TexturesDelta::default();
        d.push(
            id,
            egui::epaint::ImageDelta::full(
                ImageData::Color(std::sync::Arc::new(img)),
                TextureOptions::LINEAR,
            ),
        );
        store.apply(&mut d);
        assert!(!store.get(id).unwrap().opaque, "半透明纹理不该被标成不透明");

        let mut s = CpuSurface::new(2, 2);
        s.fill([0, 0, 255, 255]);
        let prims = [prim(tex_quad(id, 0.0, 0.0, 2.0), egui::Rect::EVERYTHING)];
        raster_frame(&mut s, &prims, &store, 1.0, None);
        let p = &s.pixels()[0..4];
        // 128 + 0*(127/255) = 128（红），0 + 255*(127/255) ≈ 127（蓝），alpha 满。
        assert_eq!(p[0], 128);
        assert_eq!(p[3], 255);
        assert!(
            (120..=135).contains(&p[2]),
            "底页蓝色应透过半透明层: {p:?}"
        );
    }

    #[test]
    #[ignore = "时间敏感的性能基准：cargo test -- --ignored --test-threads=1 单独跑"]
    fn full_page_flip_frame_stays_fast() {
        // 翻页一帧 = 邻页整页 + 当前页（半像素平移），各 1080×1920。
        // 两条都应命中 1:1 路径（整行拷纹素 / 恒定权重采样）：一帧只有拷贝与
        // 16 次乘加的活。一旦退回逐像素双线性采样，这一帧就会涨到几百毫秒。
        let mut store = TextureStore::new();
        let id = TextureId::Managed(21);
        let (w, h) = (1080usize, 1920usize);
        let mut img = egui::ColorImage::filled([w, h], Color32::BLACK);
        for y in 0..h {
            for x in 0..w {
                img[(x, y)] = Color32::from_rgb((x % 256) as u8, (y % 256) as u8, 90);
            }
        }
        let mut d = TexturesDelta::default();
        d.push(
            id,
            egui::epaint::ImageDelta::full(
                ImageData::Color(std::sync::Arc::new(img)),
                TextureOptions::LINEAR,
            ),
        );
        store.apply(&mut d);

        let side = w as f32;
        let fh = h as f32;
        let fx = 360.5f32;
        let mut s = CpuSurface::new(w as u32, h as u32);
        let t0 = std::time::Instant::now();
        let p_int = [prim(
            tex_quad_wh(id, 0.0, 0.0, side, fh),
            egui::Rect::EVERYTHING,
        )];
        raster_frame(&mut s, &p_int, &store, 1.0, None);
        let ms_int = t0.elapsed().as_secs_f64() * 1000.0;
        let t1 = std::time::Instant::now();
        let p_frac = [prim(
            tex_quad_wh(id, fx, 0.0, side, fh),
            egui::Rect::EVERYTHING,
        )];
        raster_frame(&mut s, &p_frac, &store, 1.0, None);
        let ms_frac = t1.elapsed().as_secs_f64() * 1000.0;
        println!("整像素平移整页: {ms_int:.1}ms / 半像素平移整页: {ms_frac:.1}ms");
        // 阈值按「能抓到退化」定，不按绝对性能定：一旦整页退回逐像素双线性采样，
        // 这两个数会涨到上百毫秒，留足机器抖动的余量才不会误报。
        assert!(
            ms_int < 20.0 && ms_frac < 45.0,
            "整页帧耗时 int={ms_int:.1}ms frac={ms_frac:.1}ms：1:1 快速路径没命中"
        );
    }

    #[test]
    #[ignore = "时间敏感的性能基准：cargo test -- --ignored --test-threads=1 单独跑"]
    fn curl_flip_frame_stays_fast() {
        // 仿真翻页一帧 = 邻页整屏 + 投阴影 + 正面（还没被卷走的部分）+ 卷过去的纸背
        // + 纸背自阴影。网格直接取上屏那套 `flip::curl_frame`：邻页与正面必须命中
        // 1:1 整行拷贝，卷曲段是横向压缩的带子走恒定权重采样，阴影带是纯色三角带，
        // 整帧应稳定在 10ms 量级。
        let mut store = TextureStore::new();
        let id = TextureId::Managed(22);
        let (w, h) = (1080usize, 1920usize);
        let mut img = egui::ColorImage::filled([w, h], Color32::BLACK);
        for y in 0..h {
            for x in 0..w {
                img[(x, y)] = Color32::from_rgb((x % 256) as u8, (y % 256) as u8, 90);
            }
        }
        let mut d = TexturesDelta::default();
        d.push(
            id,
            egui::epaint::ImageDelta::full(
                ImageData::Color(std::sync::Arc::new(img)),
                TextureOptions::LINEAR,
            ),
        );
        store.apply(&mut d);

        let rect =
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(w as f32, h as f32));
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        // 手指从页右边中线往左拖到 45%，与上屏同一条路径：`curl_params` 反算卷起点 /
        // 方向 / 半径，`curl_frame` 按扫描线切带生成网格。
        let start = egui::pos2(rect.right(), rect.center().y);
        let pointer = egui::pos2(rect.right() - 0.45 * w as f32, start.y);
        let (cpos, cdir, radius) =
            crate::flip::curl_params(rect, crate::flip::CURL_RIGHT, start, pointer).unwrap();
        let g = crate::flip::curl_frame(
            rect,
            cpos,
            cdir,
            radius,
            id,
            uv,
            Color32::WHITE,
            Color32::from_rgb(226, 218, 203),
        );
        let neighbor = crate::flip::flat_page(id, rect, uv, Color32::WHITE);

        let mut s = CpuSurface::new(w as u32, h as u32);
        // 与 `paint_flip` 同序：邻页 → 投阴影 → 正面 → 纸背 → 自阴影。
        let prims: Vec<ClippedPrimitive> = vec![
            prim(neighbor.clone(), egui::Rect::EVERYTHING),
            prim(g.drop.clone(), egui::Rect::EVERYTHING),
            prim(g.front.clone(), egui::Rect::EVERYTHING),
            prim(g.back.clone(), egui::Rect::EVERYTHING),
            prim(g.self_shadow.clone(), egui::Rect::EVERYTHING),
        ];
        let mut best = f64::MAX;
        for _ in 0..20 {
            let t = std::time::Instant::now();
            raster_frame(&mut s, &prims, &store, 1.0, None);
            best = best.min(t.elapsed().as_secs_f64() * 1000.0);
        }
        // 分项：整帧耗时里谁在占大头。邻页与正面是带宽活，卷曲段是逐像素采样活。
        let mut only = |m: Mesh, name: &str| {
            let p = [prim(m, egui::Rect::EVERYTHING)];
            let mut best = f64::MAX;
            for _ in 0..20 {
                let t = std::time::Instant::now();
                raster_frame(&mut s, &p, &store, 1.0, None);
                best = best.min(t.elapsed().as_secs_f64() * 1000.0);
            }
            let _ = stats::take();
            raster_frame(&mut s, &p, &store, 1.0, None);
            println!("  {name} 分支 {:?}", stats::take());
            best
        };
        let ms_neighbor = only(neighbor, "邻页");
        let ms_shadow = only(g.drop, "投阴影") + only(g.self_shadow, "自阴影");
        let ms_front = only(g.front.clone(), "正面");
        let ms_back = only(g.back.clone(), "纸背");
        println!(
            "仿真翻页整帧: {best:.1}ms（邻页 {ms_neighbor:.1} / 阴影 {ms_shadow:.1} / 正面 {ms_front:.1} / 纸背 {ms_back:.1}）"
        );
        let _ = stats::take();
        raster_frame(&mut s, &prims, &store, 1.0, None);
        println!(
            "整帧分支像素 [轴对齐/查表/仅a/逐像素/常量/卷边/last/scan/area小/满]: {:?}",
            stats::take()
        );
        assert!(best < 25.0, "仿真翻页整帧 {best:.1}ms：邻页或正面没命中 1:1 拷贝");
    }

    /// 卷曲网格（CurlMesh 那套）的几何代价探针：竖边对齐但横向压缩的带子
    /// 能不能走「恒定权重」快路径，以及顶点色渐变（自阴影）会不会退化成逐像素。
    /// 这两个结论决定新翻页实现能切多少条带、阴影能不能直接烘进顶点色。
    #[test]
    #[ignore]
    fn measure_curl_paths() {
        let mut store = TextureStore::new();
        let id = TextureId::Managed(23);
        let (w, h) = (1080usize, 1920usize);
        let mut img = egui::ColorImage::filled([w, h], Color32::BLACK);
        for y in 0..h {
            for x in 0..w {
                img[(x, y)] = Color32::from_rgb((x % 256) as u8, (y % 256) as u8, 90);
            }
        }
        let mut d = TexturesDelta::default();
        d.push(
            id,
            egui::epaint::ImageDelta::full(
                ImageData::Color(std::sync::Arc::new(img)),
                TextureOptions::LINEAR,
            ),
        );
        store.apply(&mut d);

        let mut s = CpuSurface::new(w as u32, h as u32);
        let mut run = |name: &str, m: Mesh| {
            let p = [prim(m, egui::Rect::EVERYTHING)];
            let mut best = f64::MAX;
            for _ in 0..5 {
                let t = std::time::Instant::now();
                raster_frame(&mut s, &p, &store, 1.0, None);
                best = best.min(t.elapsed().as_secs_f64() * 1000.0);
            }
            let st = stats::take();
            println!(
                "{name}: {best:.1}ms [轴对齐 {} / 查表 {} / 逐像素 {} / 常量 {} / 卷边 {}]",
                st[0], st[1], st[3], st[4], st[5]
            );
        };

        let mut rot = tex_quad_wh(id, 0.0, 0.0, w as f32, h as f32);
        let c = egui::pos2(w as f32 / 2.0, h as f32 / 2.0);
        let (sn, cs) = (0.3f32.sin(), 0.3f32.cos());
        for v in &mut rot.vertices {
            let p = v.pos - c;
            v.pos = egui::pos2(c.x + p.x * cs - p.y * sn, c.y + p.x * sn + p.y * cs);
        }
        run("整页旋转(逐像素兜底)", rot);

        let mut band = Mesh::default();
        band.texture_id = id;
        let (x0, x1) = (500.0f32, 1080.0f32);
        for (pos, uv) in [
            (egui::pos2(x0, 0.0), egui::pos2(0.0, 0.0)),
            (egui::pos2(x1, 0.0), egui::pos2(0.5, 0.0)),
            (egui::pos2(x1, h as f32), egui::pos2(0.5, 1.0)),
            (egui::pos2(x0, h as f32), egui::pos2(0.0, 1.0)),
        ] {
            band.vertices.push(Vertex {
                pos,
                uv,
                color: Color32::WHITE,
            });
        }
        band.indices = vec![0, 1, 2, 0, 2, 3];
        run("竖向对齐带(横向压缩)", band.clone());

        let mut grad = band;
        grad.vertices[0].color = Color32::from_rgb(40, 40, 40);
        grad.vertices[3].color = Color32::from_rgb(40, 40, 40);
        run("同上+顶点色渐变", grad);

        let mut strips = Mesh::default();
        strips.texture_id = id;
        for i in 0..12 {
            let t = i as f32 / 12.0;
            let xa = 480.0 + t * 60.0;
            let xb = xa + 50.0;
            let ua = t * 0.6;
            let ub = ua + 0.6 / 12.0;
            let base = strips.vertices.len() as u32;
            for (pos, uv) in [
                (egui::pos2(xa, 0.0), egui::pos2(ua, 0.0)),
                (egui::pos2(xb, 0.0), egui::pos2(ub, 0.0)),
                (egui::pos2(xb, h as f32), egui::pos2(ub, 1.0)),
                (egui::pos2(xa, h as f32), egui::pos2(ua, 1.0)),
            ] {
                strips.vertices.push(Vertex {
                    pos,
                    uv,
                    color: Color32::WHITE,
                });
            }
            strips.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        run("12 条卷曲带合并", strips);
    }

    #[test]
    fn clear_primitive_erases_region() {
        let mut s = CpuSurface::new(8, 8);
        s.fill([10, 20, 30, 255]);
        let prims = [ClippedPrimitive {
            clip_rect: egui::Rect::EVERYTHING,
            primitive: Primitive::Clear(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(2.0, 2.0))),
        }];
        raster_frame(&mut s, &prims, &TextureStore::new(), 1.0, None);
        assert_eq!(&s.pixels()[0..4], &[0, 0, 0, 0]);
    }
}