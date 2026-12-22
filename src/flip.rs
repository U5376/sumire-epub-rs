//! 1:1 复刻 android-pagecurl-master（`fi.harism.curl`）的仿真翻页。
//!
//! 原库在 GL 里画 3D 网格：把页面矩形平移到「卷起点」、按卷起方向旋转，再按扫描线
//! 切带，带内顶点沿半径 `radius` 的圆柱半周卷起。它默认用正交投影，`z` 不参与屏幕
//! 坐标，所以这套 3D 网格投影下来正好是一张 2D 三角带 —— 直接交给 `egui::Mesh`
//! 就能被本项目的 CPU 光栅化后端画出来，不需要 3D 管线。
//!
//! 本模块逐段对应 `CurlMesh.curl()`、`CurlMesh.getIntersections()`、
//! `CurlView.updateCurlPos()` 与 `CurlView.setCurlPos()`，常量也照抄：最多 10 段、
//! 自阴影与投阴影都开、单页模式下不左右翻转纹理。

use egui::{Color32, Mesh, Pos2, Rect, TextureId, Vec2};

/// 原库的默认触摸压力。`mEnableTouchPressure` 默认关闭，取不到真实压力时
/// 一律按 0.8 算，半径 = 页宽 / 3 × (1 - 0.8) = 页宽的 1/15：
/// 卷起来是紧贴折边的一小卷纸，而不是半页大的弧。
const DEFAULT_PRESSURE: f32 = 0.8;

/// 卷起下一页：手指从右往左拖，纸从右边缘翻起。
pub const CURL_RIGHT: i8 = 1;
/// 卷起上一页：手指从左往右拖，纸从左边缘翻起。
pub const CURL_LEFT: i8 = -1;
/// 卷曲最多切成多少段（原库 `new CurlMesh(10)`）。
pub const MAX_SPLITS: usize = 10;

/// 原库阴影内外两色的 alpha：内 0.5、外 0。
const SHADOW_INNER_ALPHA: f32 = 0.5;

/// 网格顶点。`tx/ty` 是页内归一化纹理坐标（0..1），`px/py` 是自阴影的半影方向，
/// `cf` 是自阴影的颜色系数（原库 `mColorFactor`，默认 1）。
#[derive(Clone, Copy)]
struct V {
    x: f64,
    y: f64,
    z: f64,
    tx: f64,
    ty: f64,
    px: f64,
    py: f64,
    cf: f32,
}

impl V {
    fn new(x: f64, y: f64, tx: f64, ty: f64, px: f64, py: f64) -> Self {
        V {
            x,
            y,
            z: 0.0,
            tx,
            ty,
            px,
            py,
            cf: 1.0,
        }
    }

    /// 原库 `Vertex.rotateZ`：位置与半影方向一起转。
    fn rotate_z(&mut self, theta: f64) {
        let (s, c) = theta.sin_cos();
        let x = self.x * c + self.y * s;
        let y = self.x * -s + self.y * c;
        self.x = x;
        self.y = y;
        let px = self.px * c + self.py * s;
        let py = self.px * -s + self.py * c;
        self.px = px;
        self.py = py;
    }

    fn translate(&mut self, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
    }
}

/// 阴影顶点：位置 + 半影偏移 + 半影颜色系数（0 在外沿、1 贴着纸）。
struct ShadowV {
    x: f64,
    y: f64,
    pen_x: f64,
    pen_y: f64,
    pc: f64,
}

/// 一帧翻页的全部网格，按原库的绘制顺序给出。
pub struct CurlFrame {
    /// 露出来的邻页（整块平铺，1:1 拷纹素）
    pub page: Option<Mesh>,
    /// 投在邻页上的影子
    pub drop: Mesh,
    /// 正面：还没被卷走的那部分（含卷曲里朝向正面的部分）
    pub front: Mesh,
    /// 背面：卷过去的纸背
    pub back: Mesh,
    /// 纸背自己的影子（压在最上层）
    pub self_shadow: Mesh,
}

/// 平铺一整页：邻页就是一张原样的纹理矩形。
pub fn flat_page(tex: TextureId, rect: Rect, uv: Rect, tint: Color32) -> Mesh {
    let mut m = Mesh::default();
    m.texture_id = tex;
    let i = 0;
    m.vertices.push(egui::epaint::Vertex {
        pos: rect.left_top(),
        uv: uv.left_top(),
        color: tint,
    });
    m.vertices.push(egui::epaint::Vertex {
        pos: rect.right_top(),
        uv: uv.right_top(),
        color: tint,
    });
    m.vertices.push(egui::epaint::Vertex {
        pos: rect.left_bottom(),
        uv: uv.left_bottom(),
        color: tint,
    });
    m.vertices.push(egui::epaint::Vertex {
        pos: rect.right_bottom(),
        uv: uv.right_bottom(),
        color: tint,
    });
    m.indices.extend_from_slice(&[i, i + 1, i + 2, i + 1, i + 3, i + 2]);
    m
}

/// 把颜色按系数压暗。原库 `addVertex` 里只乘 RGB，alpha 原样保留：
/// `mColorFactor * red / 255f ... , alpha(mColor) / 255f`。
fn dim(c: Color32, k: f32) -> Color32 {
    if k >= 0.999 {
        return c;
    }
    let k = k.max(0.0);
    Color32::from_rgba_premultiplied(
        (c.r() as f32 * k) as u8,
        (c.g() as f32 * k) as u8,
        (c.b() as f32 * k) as u8,
        c.a(),
    )
}

/// 页面矩形四个角（0 左上、1 左下、2 右上、3 右下），纹理坐标 0..1，
/// 半影方向按原库 `CurlMesh` 构造函数里的写法分给四个角。
fn corners(rect: Rect) -> [V; 4] {
    [
        V::new(rect.left() as f64, rect.top() as f64, 0.0, 0.0, -1.0, 1.0),
        V::new(
            rect.left() as f64,
            rect.bottom() as f64,
            0.0,
            1.0,
            -1.0,
            -1.0,
        ),
        V::new(
            rect.right() as f64,
            rect.top() as f64,
            1.0,
            0.0,
            1.0,
            1.0,
        ),
        V::new(
            rect.right() as f64,
            rect.bottom() as f64,
            1.0,
            1.0,
            1.0,
            -1.0,
        ),
    ]
}

/// 原库 `getIntersections`：扫描线与矩形四条边的交点。
fn intersections(v: &[V; 4], lines: &[[usize; 2]; 4], scan_x: f64) -> Vec<V> {
    let mut out = Vec::with_capacity(2);
    for l in lines {
        let (v1, v2) = (&v[l[0]], &v[l[1]]);
        if v1.x > scan_x && v2.x < scan_x {
            let c = (scan_x - v2.x) / (v1.x - v2.x);
            let mut n = *v2;
            n.x = scan_x;
            n.y += (v1.y - v2.y) * c;
            n.tx += (v1.tx - v2.tx) * c;
            n.ty += (v1.ty - v2.ty) * c;
            n.px += (v1.px - v2.px) * c;
            n.py += (v1.py - v2.py) * c;
            out.push(n);
        }
    }
    out
}

/// 把一串顶点接成三角带。前 `head` 个顶点用 `head_tint`（正面纸色），其余用
/// `tail_tint`（纸背色）。原库在 `curl()` 里按每个顶点的 `textureFront` 决定颜色，
/// 而背面条带开头那两个顶点是与正面共用的（`backStartIdx = frontCount - 2`），
/// 它们仍属正面，所以仍是正面色。
fn strip(verts: &[V], uv: Rect, head: usize, head_tint: Color32, tail_tint: Color32) -> Mesh {
    let mut m = Mesh::default();
    if verts.len() < 3 {
        return m;
    }
    for (i, v) in verts.iter().enumerate() {
        let tint = if i < head { head_tint } else { tail_tint };
        m.vertices.push(egui::epaint::Vertex {
            pos: Pos2::new(v.x as f32, v.y as f32),
            uv: Pos2::new(
                uv.left() + v.tx as f32 * uv.width(),
                uv.top() + v.ty as f32 * uv.height(),
            ),
            color: dim(tint, v.cf),
        });
    }
    let n = verts.len() as u32;
    for i in 0..n - 2 {
        m.indices.extend_from_slice(&[i, i + 1, i + 2]);
    }
    m
}

/// 阴影带：每个阴影顶点出「内顶点（半透明黑）+ 外顶点（全透明）」，连成三角带。
fn shadow_strip(shadow: &[ShadowV]) -> Mesh {
    let mut m = Mesh::default();
    if shadow.len() < 2 {
        return m;
    }
    for s in shadow {
        let a = (SHADOW_INNER_ALPHA * s.pc as f32).clamp(0.0, 1.0);
        let inner = Color32::from_rgba_premultiplied(0, 0, 0, (a * 255.0) as u8);
        m.colored_vertex(Pos2::new(s.x as f32, s.y as f32), inner);
        m.colored_vertex(
            Pos2::new((s.x + s.pen_x) as f32, (s.y + s.pen_y) as f32),
            Color32::TRANSPARENT,
        );
    }
    let n = shadow.len() as u32;
    for i in 0..n - 1 {
        let b = i * 2;
        m.indices.extend_from_slice(&[b, b + 1, b + 2, b + 1, b + 3, b + 2]);
    }
    m
}

/// 原库 `CurlMesh.curl()` 的完整移植：给定卷起点、卷起方向（已归一化）与半径，
/// 生成正面 / 背面 / 投阴影 / 自阴影四批网格。
///
/// `uv` 是页纹理在本项目整张画布纹理里的位置，`tint` 是正面页色，`back_tint`
/// 是纸背页色（原库没有背面贴图时纸背仍采样正面纹理，只换个颜色）。
pub fn curl_frame(
    rect: Rect,
    curl_pos: Pos2,
    curl_dir: Vec2,
    radius: f64,
    tex: TextureId,
    uv: Rect,
    tint: Color32,
    back_tint: Color32,
) -> CurlFrame {
    let dist = (curl_dir.x as f64).hypot(curl_dir.y as f64);
    if dist == 0.0 || radius <= 0.0 {
        return CurlFrame {
            page: None,
            drop: Mesh::default(),
            front: flat_page(tex, rect, uv, tint),
            back: Mesh::default(),
            self_shadow: Mesh::default(),
        };
    }
    let dir = Vec2::new(curl_dir.x / dist as f32, curl_dir.y / dist as f32);

    // 卷起方向换算成旋转角：方向朝右（1,0）时角度为 0。
    let mut curl_angle = (dir.x as f64).clamp(-1.0, 1.0).acos();
    if dir.y > 0.0 {
        curl_angle = -curl_angle;
    }

    // 矩形平移到卷起点并按 -curlAngle 旋转，顶点按 x 降序排好。
    let cs = corners(rect);
    let mut rot = [V::new(0.0, 0.0, 0.0, 0.0, 0.0, 0.0); 4];
    let mut order: Vec<usize> = Vec::with_capacity(4);
    for i in 0..4 {
        let mut v = cs[i];
        v.translate(-(curl_pos.x as f64), -(curl_pos.y as f64));
        v.rotate_z(-curl_angle);
        let mut j = 0;
        while j < order.len() {
            let v2 = rot[order[j]];
            if v.x > v2.x {
                break;
            }
            if v.x == v2.x && v.y > v2.y {
                break;
            }
            j += 1;
        }
        order.insert(j, i);
        rot[i] = v;
    }
    let rv: [V; 4] = [
        rot[order[0]],
        rot[order[1]],
        rot[order[2]],
        rot[order[3]],
    ];

    // 四条边。原库用 0 号顶点到 2、3 号的距离纠正「对角」判定。
    let mut lines: [[usize; 2]; 4] = [[0, 1], [0, 2], [1, 3], [2, 3]];
    {
        let d2 = ((rv[0].x - rv[2].x).powi(2) + (rv[0].y - rv[2].y).powi(2)).sqrt();
        let d3 = ((rv[0].x - rv[3].x).powi(2) + (rv[0].y - rv[3].y).powi(2)).sqrt();
        if d2 > d3 {
            lines[1][1] = 3;
            lines[2][1] = 2;
        }
    }

    // 卷曲弧长与扫描线：0 是卷起点，往左每段 -curlLength/(splits-1)，
    // 最后一条落在矩形最左顶点的左边，把「整张都翻过去」的那片也兜进来。
    let curl_length = std::f64::consts::PI * radius;
    let mut scan: Vec<f64> = Vec::with_capacity(MAX_SPLITS + 2);
    scan.push(0.0);
    for i in 1..MAX_SPLITS {
        scan.push(-curl_length * i as f64 / (MAX_SPLITS - 1) as f64);
    }
    scan.push(rv[3].x - 1.0);

    let mut scan_xmax = rv[0].x + 1.0;
    let mut verts: Vec<V> = Vec::with_capacity(4 + 2 + 2 * MAX_SPLITS);
    let mut front_count = 0usize;
    let mut back_count = 0usize;
    let mut drop: Vec<ShadowV> = Vec::new();
    let mut selfs: Vec<ShadowV> = Vec::new();

    for (i, &scan_min) in scan.iter().enumerate() {
        let mut output: Vec<V> = Vec::with_capacity(6);
        // 落在本条扫描区里的原始顶点，连同它在对边上的交点一起输出。
        for j in 0..4 {
            let v = rv[j];
            if v.x >= scan_min && v.x <= scan_xmax {
                let inter = intersections(&rv, &lines, v.x);
                if inter.len() == 1 && inter[0].y > v.y {
                    output.push(inter[0]);
                    output.push(v);
                } else if inter.len() <= 1 {
                    output.push(v);
                    output.extend_from_slice(&inter);
                }
            }
        }
        // 扫描线与矩形的交点：按 y 从高到低排，三角带才不翻面。
        let inter = intersections(&rv, &lines, scan_min);
        if inter.len() == 2 {
            if inter[0].y < inter[1].y {
                output.push(inter[1]);
                output.push(inter[0]);
            } else {
                output.extend_from_slice(&inter);
            }
        }

        for mut v in output {
            // 原库的 `textureFront`：只决定这个顶点算正面还是背面，同一扫描线上的
            // 顶点 `rotY` 相同、`z` 相同，所以整条带必然同面，计数就够了。
            if i == 0 {
                // 卷起点右边：还没被卷走的纸，原样 1:1。
                front_count += 1;
            } else if i == scan.len() - 1 || curl_length == 0.0 {
                // 弧长之外的整片：镜像到背面，平躺在纸背一侧。
                v.x = -(curl_length + v.x);
                v.z = 2.0 * radius;
                v.px = -v.px;
                back_count += 1;
            } else {
                // 卷曲段：x 在 [-curlLength, 0]，映射到圆柱半周。
                let rot_y = std::f64::consts::PI * (v.x / curl_length);
                v.x = radius * rot_y.sin();
                v.z = radius - radius * rot_y.cos();
                v.px *= rot_y.cos();
                v.cf = (0.1 + 0.9 * (rot_y.sin() + 1.0).sqrt()) as f32;
                if v.z >= radius {
                    back_count += 1;
                } else {
                    front_count += 1;
                }
            }

            v.rotate_z(curl_angle);
            v.translate(curl_pos.x as f64, curl_pos.y as f64);

            // 投阴影：卷曲段朝外的纸背把影子投到邻页上，越靠近卷起点越深。
            if v.z > 0.0 && v.z <= radius {
                let s = ShadowV {
                    x: v.x,
                    y: v.y,
                    pen_x: (v.z / 2.0) * -(dir.x as f64),
                    pen_y: (v.z / 2.0) * -(dir.y as f64),
                    pc: v.z / radius,
                };
                let idx = (drop.len() + 1) / 2;
                drop.insert(idx, s);
            }
            // 自阴影：翻过去的纸背在自己的折边内侧压一道暗边。
            if v.z > radius {
                let s = ShadowV {
                    x: v.x,
                    y: v.y,
                    pen_x: ((v.z - radius) / 3.0) * v.px,
                    pen_y: ((v.z - radius) / 3.0) * v.py,
                    pc: (v.z - radius) / (2.0 * radius),
                };
                let idx = (selfs.len() + 1) / 2;
                selfs.insert(idx, s);
            }

            verts.push(v);
        }

        scan_xmax = scan_min;
    }

    // 正面 = 缓冲区前段，背面从正面的最后两个顶点接上（原库 `backStartIdx`），
    // 这样正反两面在卷边处共边，不会裂开一条缝。
    let fend = front_count.min(verts.len());
    let mut front = strip(&verts[..fend], uv, fend, tint, tint);
    front.texture_id = tex;
    let bstart = fend.saturating_sub(2);
    let bend = (fend + back_count).min(verts.len());
    // 背面条带开头 `shared` 个顶点与正面共用，原库按它们各自的 `textureFront`
    // 仍然给正面纸色，所以这里也保留正面色。
    let shared = fend - bstart;
    let mut back = strip(&verts[bstart..bend], uv, shared, tint, back_tint);
    back.texture_id = tex;

    CurlFrame {
        page: None,
        drop: shadow_strip(&drop),
        front,
        back,
        self_shadow: shadow_strip(&selfs),
    }
}

/// 原库 `updateCurlPos` + `setCurlPos` 的移植：由起手点与当前指针算出
/// （卷起点, 卷起方向, 半径）。返回 `None` 表示这一帧还没有卷（纸还是平的）。
///
/// 全部在「页左上角为原点」的局部坐标里算，与原库的 `pageRect.left = 0` 对齐，
/// 最后再平移回屏幕坐标。
pub fn curl_params(rect: Rect, sign: i8, start: Pos2, pointer: Pos2) -> Option<(Pos2, Vec2, f64)> {
    let w = rect.width().max(1.0);
    let h = rect.height().max(1.0);
    let start = start - rect.min;
    let mut pos = pointer - rect.min;
    let mut dir = Vec2::ZERO;
    let mut radius = (w / 3.0 * (1.0 - DEFAULT_PRESSURE)) as f64;
    let pi = std::f64::consts::PI;

    if sign == CURL_RIGHT {
        dir = pos - start;
        let dist = dir.length() as f64;
        let page_w = w as f64;
        // 拖到对侧太远时弧长收短，半径跟着变小。
        let mut curl_len = radius * pi;
        if dist > page_w * 2.0 - curl_len {
            curl_len = (page_w * 2.0 - dist).max(0.0);
            radius = curl_len / pi;
        }
        if dist >= curl_len {
            // 拖得比弧长还远：卷起点整体跟着平移，半径顶到页左边。
            let translate = (dist - curl_len) / 2.0;
            radius = (pos.x.min(radius as f32)).max(0.0) as f64;
            pos.y -= (dir.y as f64 * translate / dist) as f32;
        } else {
            // 弧长之内：卷起点沿拖动方向做正弦缓动，手感是「纸先慢慢跟上来」。
            let angle = pi * (dist / curl_len).sqrt();
            let translate = radius * angle.sin();
            pos.x += (dir.x as f64 * translate / dist) as f32;
            pos.y += (dir.y as f64 * translate / dist) as f32;
        }
        // 卷起点不能越过页右边（越过去就是没卷），也不能压到页左边。
        if pos.x >= w {
            return None;
        }
        if pos.x < 0.0 {
            pos.x = 0.0;
        }
        // 方向修正：卷起方向若指到页外，改成指向页内角点。
        if dir.y != 0.0 {
            let left_y = pos.y + pos.x * dir.x / dir.y;
            if dir.y < 0.0 && left_y < 0.0 {
                dir.x = pos.y;
                dir.y = -pos.x;
            } else if dir.y > 0.0 && left_y > h {
                dir.x = h - pos.y;
                dir.y = pos.x;
            }
        }
    } else {
        // 单页模式下翻上一页：卷起点贴着左边缘，指针只是把纸推出去。
        radius = (pos.x.min(radius as f32)).max(0.0) as f64;
        pos.x -= (w - pos.x).min(radius as f32);
        dir.x = pos.x + start.x;
        dir.y = pos.y - start.y;
        if pos.x >= w {
            return None;
        }
        if pos.x < 0.0 {
            pos.x = 0.0;
        }
        // 原库 `setCurlPos` 里「上一页 + 单页模式」走的是第一分支（用 PAGE_RIGHT
        // 的矩形、以左边缘为基准），不是双页模式的右边缘公式。
        if dir.y != 0.0 {
            let left_y = pos.y + pos.x * dir.x / dir.y;
            if dir.y < 0.0 && left_y < 0.0 {
                dir.x = pos.y;
                dir.y = -pos.x;
            } else if dir.y > 0.0 && left_y > h {
                dir.x = h - pos.y;
                dir.y = pos.x;
            }
        }
    }

    let d = (dir.x as f64).hypot(dir.y as f64);
    if d == 0.0 {
        return None;
    }
    Some((rect.min + pos, dir, radius))
}

#[cfg(test)]
mod diag {
    use super::*;
    use egui::{pos2, vec2};

    fn in_tri(p: Pos2, a: Pos2, b: Pos2, c: Pos2) -> bool {
        let s = |p1: Pos2, p2: Pos2, p3: Pos2| {
            (p1.x - p3.x) * (p2.y - p3.y) - (p2.x - p3.x) * (p1.y - p3.y)
        };
        let d1 = s(p, a, b);
        let d2 = s(p, b, c);
        let d3 = s(p, c, a);
        let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
        let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
        !(neg && pos)
    }

    fn covers(m: &Mesh, p: Pos2) -> bool {
        let mut i = 0;
        while i + 2 < m.indices.len() {
            let a = m.vertices[m.indices[i] as usize].pos;
            let b = m.vertices[m.indices[i + 1] as usize].pos;
            let c = m.vertices[m.indices[i + 2] as usize].pos;
            if in_tri(p, a, b, c) {
                return true;
            }
            i += 3;
        }
        false
    }

    fn draw(tag: &str, rect: Rect, prog: f32, dy_frac: f32) {
        let w = rect.width();
        let h = rect.height();
        let edge_x = rect.right();
        let start = pos2(edge_x, rect.top() + 0.5 * h);
        let pointer = pos2(edge_x - prog * w, start.y + dy_frac * h);
        let (cpos, cdir, radius) =
            curl_params(rect, CURL_RIGHT, start, pointer).unwrap_or((rect.center(), Vec2::ZERO, 0.0));
        let g = curl_frame(
            rect,
            cpos,
            cdir,
            radius,
            TextureId::Managed(1),
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
            Color32::from_rgb(226, 218, 203),
        );
        println!(
            "== {tag} prog={prog} dy={dy_frac} cpos=({:.0},{:.0}) dir=({:.3},{:.3}) r={:.1} front={} back={} drop={} self={}",
            cpos.x, cpos.y, cdir.x, cdir.y, radius,
            g.front.vertices.len(), g.back.vertices.len(),
            g.drop.vertices.len(), g.self_shadow.vertices.len()
        );
        let (cw, ch) = (48usize, 26usize);
        for row in 0..ch {
            let mut line = String::new();
            for col in 0..cw {
                let p = pos2(
                    rect.left() + (col as f32 + 0.5) * w / cw as f32,
                    rect.top() + (row as f32 + 0.5) * h / ch as f32,
                );
                let c = if covers(&g.self_shadow, p) {
                    's'
                } else if covers(&g.back, p) {
                    'B'
                } else if covers(&g.front, p) {
                    'F'
                } else if covers(&g.drop, p) {
                    'd'
                } else {
                    '.'
                };
                line.push(c);
            }
            println!("{line}");
        }
    }

    #[test]
    #[ignore = "诊断用：打印卷页形状的 ASCII 覆盖图"]
    fn curl_shape_ascii() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(480.0, 640.0));
        for prog in [0.05f32, 0.2, 0.4, 0.6, 0.8, 1.0] {
            draw("横向拖", rect, prog, 0.0);
        }
        draw("斜向拖", rect, 0.4, 0.35);
    }
}