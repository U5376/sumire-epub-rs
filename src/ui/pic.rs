//! 位图容器：预乘 RGBA8888。
//!
//! 内置 UI 层不再经过 egui 纹理商店，页面画布 / 封面 / 主题缩略图统一用 `Pic`：
//! `tiny_skia::Pixmap` 渲染结果直接拷进 `Pic`，上屏时按物理像素 1:1 贴进
//! [`crate::platform::cpu::CpuSurface`]（同尺寸走整行 memcpy，翻页动画时只做裁剪拷贝）。

#[derive(Clone)]
pub struct Pic {
    pub w: u32,
    pub h: u32,
    /// 预乘 alpha 的 RGBA8888，长度 = w * h * 4。
    pub data: Vec<u8>,
}

impl Pic {
    pub fn new(w: u32, h: u32, data: Vec<u8>) -> Pic {
        debug_assert_eq!(data.len(), w as usize * h as usize * 4);
        Pic { w, h, data }
    }

    /// 纯色图（输入为直通 RGBA，内部转预乘）。
    pub fn solid(w: u32, h: u32, rgba: [u8; 4]) -> Pic {
        let a = rgba[3] as u32;
        let p = [
            (rgba[0] as u32 * a / 255) as u8,
            (rgba[1] as u32 * a / 255) as u8,
            (rgba[2] as u32 * a / 255) as u8,
            rgba[3],
        ];
        let mut data = vec![0u8; w as usize * h as usize * 4];
        for px in data.chunks_exact_mut(4) {
            px.copy_from_slice(&p);
        }
        Pic { w, h, data }
    }

    /// 1x1 白色图（缺封面时占位用）。
    pub fn white() -> Pic {
        Pic { w: 1, h: 1, data: vec![255, 255, 255, 255] }
    }

    pub fn from_pixmap(pm: &tiny_skia::Pixmap) -> Pic {
        Pic { w: pm.width(), h: pm.height(), data: pm.data().to_vec() }
    }

    /// 直接接管 `Pixmap` 的像素缓冲，省掉一次整页（约 7MB）拷贝。
    pub fn from_pixmap_owned(pm: tiny_skia::Pixmap) -> Pic {
        let w = pm.width();
        let h = pm.height();
        Pic { w, h, data: pm.take() }
    }

    /// 直通 RGBA（例如 `decode_cover` 的返回值）转预乘。
    pub fn from_rgba_unmultiplied(w: u32, h: u32, data: &[u8]) -> Pic {
        let mut out = Vec::with_capacity(data.len());
        for px in data.chunks_exact(4) {
            let a = px[3] as u32;
            out.push((px[0] as u32 * a / 255) as u8);
            out.push((px[1] as u32 * a / 255) as u8);
            out.push((px[2] as u32 * a / 255) as u8);
            out.push(px[3]);
        }
        Pic { w, h, data: out }
    }

    /// 用 `importer::decode_cover` 把封面按原比例完整解码进 `w × h` 盒子（contain，不裁剪）；
    /// 返回的 `Pic` 宽高是实际显示尺寸（至少一边贴住盒子）。
    pub fn decode_cover(bytes: &[u8], w: u32, h: u32) -> Option<Pic> {
        let (data, dw, dh) = crate::importer::decode_cover(bytes, w.max(1), h.max(1))?;
        Some(Pic::from_rgba_unmultiplied(dw, dh, &data))
    }

    /// 把已有位图按 contain 比例缩进 `box_w × box_h`（只用于同封面已缓存的大图 → 小图，
    /// 避免为了文件夹小缩略图再读盘解一遍 JPEG）。缩小用区域平均，保持预乘通道一致。
    pub fn fit_into(&self, box_w: u32, box_h: u32) -> Pic {
        let bw = box_w.max(1) as f32;
        let bh = box_h.max(1) as f32;
        let s = (bw / self.w.max(1) as f32).min(bh / self.h.max(1) as f32);
        let dw = ((self.w as f32 * s).round().max(1.0) as u32).min(box_w.max(1));
        let dh = ((self.h as f32 * s).round().max(1.0) as u32).min(box_h.max(1));
        if dw == self.w && dh == self.h {
            return self.clone();
        }
        let sw = self.w.max(1) as usize;
        let sh = self.h.max(1) as usize;
        let mut out = vec![0u8; dw as usize * dh as usize * 4];
        for y in 0..dh as usize {
            let y0 = y * sh / dh as usize;
            let y1 = (((y + 1) * sh + dh as usize - 1) / dh as usize).max(y0 + 1).min(sh);
            for x in 0..dw as usize {
                let x0 = x * sw / dw as usize;
                let x1 = (((x + 1) * sw + dw as usize - 1) / dw as usize).max(x0 + 1).min(sw);
                let mut acc = [0u32; 4];
                let mut n = 0u32;
                for sy in y0..y1 {
                    let row = sy * sw * 4;
                    for sx in x0..x1 {
                        let o = row + sx * 4;
                        acc[0] += self.data[o] as u32;
                        acc[1] += self.data[o + 1] as u32;
                        acc[2] += self.data[o + 2] as u32;
                        acc[3] += self.data[o + 3] as u32;
                        n += 1;
                    }
                }
                let o = (y * dw as usize + x) * 4;
                if n > 0 {
                    out[o] = (acc[0] / n) as u8;
                    out[o + 1] = (acc[1] / n) as u8;
                    out[o + 2] = (acc[2] / n) as u8;
                    out[o + 3] = (acc[3] / n) as u8;
                }
            }
        }
        Pic { w: dw, h: dh, data: out }
    }

    /// 单行拷贝到目标整行缓冲（预乘）。
    pub fn row(&self, y: usize) -> &[u8] {
        let stride = self.w as usize * 4;
        &self.data[y * stride..(y + 1) * stride]
    }
}

impl std::fmt::Debug for Pic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pic").field("w", &self.w).field("h", &self.h).finish()
    }
}