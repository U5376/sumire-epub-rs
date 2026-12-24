//! 位图容器：预乘 RGBA8888。
//!
//! CPUI 不再经过 egui 纹理商店，页面画布 / 封面 / 主题缩略图统一用 `Pic`：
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