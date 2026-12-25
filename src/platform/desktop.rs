//! 桌面上屏后端：softbuffer 直写窗口像素（路线 A 的桌面落点）。
//!
//! 与安卓的 `ANativeWindow_lock` 是同一件事的两端：拿到一块 CPU 可写的窗口缓冲，
//! 把 [`CpuSurface`] 的脏区转成窗口要求的像素格式拷进去，然后 present。
//! 这样桌面端能本地跑通整条「CPU 整页渲染 → 脏区上屏」链路，
//! 安卓端那套没法在本机验证的部分就有了参照实现。
//!
//! 像素格式：softbuffer 要求 `0RGB`（高 8 位必须为 0，即 `00000000RRRRRRRRGGGGGGGGBBBBBBBB`），
//! 我们的帧缓冲是预乘 RGBA8888。预乘的语义恰好等价于「已经与黑底合成」，
//! 所以丢掉 alpha、只取 RGB 就是正确结果（页面底色不透明时 alpha 本来就是 255）。
//!
//! 说明：P1 阶段这个后端尚未接入主流程（`app` 仍走 egui + GL），
//! 所以先整体 `allow(dead_code)`；P2 换成 CPU 整页渲染时它成为桌面上屏路径。

#![allow(dead_code)]

use std::num::NonZeroU32;
use std::rc::Rc;

use softbuffer::{Context, Rect as SbRect, Surface};
use winit::window::Window;

use crate::platform::cpu::{CpuSurface, Rect};
use crate::platform::Presenter;

/// softbuffer 窗口表面 + 当前缓冲尺寸。
pub struct WindowPresenter {
    // `Context` 必须活得比 `Surface` 久：它持有 display 连接，
    // 先 drop 会留下悬空的 surface_impl。
    _context: Context<Rc<Window>>,
    surface: Surface<Rc<Window>, Rc<Window>>,
    window: Rc<Window>,
    size: (u32, u32),
}

impl WindowPresenter {
    /// `window` 用 `Rc` 是为了让 softbuffer 与调用方共享同一份窗口所有权
    /// （它要求 `D: HasDisplayHandle + W: HasWindowHandle`，`Rc<Window>` 两者都实现了）。
    pub fn new(window: Rc<Window>) -> Result<Self, String> {
        let context = Context::new(window.clone()).map_err(|e| e.to_string())?;
        let mut surface = Surface::new(&context, window.clone()).map_err(|e| e.to_string())?;
        let inner = window.inner_size();
        let size = (inner.width.max(1), inner.height.max(1));
        let (w, h) = (NonZeroU32::new(size.0).unwrap(), NonZeroU32::new(size.1).unwrap());
        surface.resize(w, h).map_err(|e| e.to_string())?;
        Ok(Self {
            _context: context,
            surface,
            window,
            size,
        })
    }

    pub fn window(&self) -> &Rc<Window> {
        &self.window
    }
}

impl Presenter for WindowPresenter {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn resize(&mut self, w: u32, h: u32) -> bool {
        let size = (w.max(1), h.max(1));
        if size == self.size {
            return false;
        }
        let (nw, nh) = (NonZeroU32::new(size.0).unwrap(), NonZeroU32::new(size.1).unwrap());
        if self.surface.resize(nw, nh).is_err() {
            return false;
        }
        self.size = size;
        true
    }

    fn present(&mut self, surface: &CpuSurface, dirty: Rect) -> bool {
        let Some(r) = dirty
            .clip(surface.width(), surface.height())
            .and_then(|r| r.clip(self.size.0, self.size.1))
        else {
            // 没有脏区：这一帧不需要上屏，按成功处理。
            return true;
        };
        let Ok(mut buf) = self.surface.buffer_mut() else {
            return false;
        };
        let dst_stride = self.size.0 as usize;
        if buf.len() < dst_stride * self.size.1 as usize {
            return false;
        }
        if !copy_region(
            surface.pixels(),
            surface.width() as usize * 4,
            &mut buf,
            dst_stride,
            r,
        ) {
            return false;
        }
        let damage = [SbRect {
            x: r.x,
            y: r.y,
            width: NonZeroU32::new(r.w).unwrap(),
            height: NonZeroU32::new(r.h).unwrap(),
        }];
        buf.present_with_damage(&damage).is_ok()
    }
}

/// 把 `src` 的 `r` 区域（RGBA8888 预乘）转成 `0RGB` 写进 `dst`。
/// `src_stride` 以字节计，`dst_stride` 以像素计。返回是否成功（越界或长度不够即失败）。
fn copy_region(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u32],
    dst_stride: usize,
    r: Rect,
) -> bool {
    if r.is_empty() {
        return true;
    }
    let need_src = (r.h as usize - 1) * src_stride + r.w as usize * 4;
    let need_dst = (r.h as usize - 1) * dst_stride + r.w as usize;
    if src.len() < need_src || dst.len() < need_dst {
        return false;
    }
    for y in 0..r.h as usize {
        let s_row = (r.y as usize + y) * src_stride + r.x as usize * 4;
        let d_row = (r.y as usize + y) * dst_stride + r.x as usize;
        let src_row = &src[s_row..s_row + r.w as usize * 4];
        let dst_row = &mut dst[d_row..d_row + r.w as usize];
        // 预乘 RGBA 直接丢掉 alpha：等于与黑底合成，正是 0RGB 要的结果。
        // 按 4 字节块紧循环写，去掉逐像素下标边界检查，O3 下能自动向量化；
        // 翻页动画每帧整屏上屏一次，这是除页面合成外最大的固定开销。
        for (p, o) in src_row.chunks_exact(4).zip(dst_row.iter_mut()) {
            *o = ((p[0] as u32) << 16) | ((p[1] as u32) << 8) | p[2] as u32;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_region_swizzles_to_0rgb() {
        // 4x2 源，只有 (1,0) 与 (2,1) 两个像素非零，其余透明黑。
        let mut src = vec![0u8; 4 * 2 * 4];
        src[4..8].copy_from_slice(&[0x11, 0x22, 0x33, 0xff]);
        src[(1 * 4 + 2) * 4..(1 * 4 + 2) * 4 + 4].copy_from_slice(&[0xaa, 0xbb, 0xcc, 0xff]);
        let mut dst = vec![0u32; 4 * 2];
        assert!(copy_region(&src, 16, &mut dst, 4, Rect::new(0, 0, 4, 2)));
        assert_eq!(dst[1], 0x0011_2233);
        assert_eq!(dst[6], 0x00aa_bbcc);
        assert_eq!(dst[0], 0, "源里的透明像素不该被写脏");
    }

    #[test]
    fn copy_region_respects_offsets_and_stride() {
        // 源行距 24 字节（6 像素），目标行距 8 像素：两边都带填充。
        let mut src = vec![0u8; 24 * 2];
        for y in 0..2 {
            let o = y * 24 + 3 * 4;
            src[o..o + 4].copy_from_slice(&[1, 2, 3, 255]);
        }
        let mut dst = vec![0u32; 8 * 2];
        assert!(copy_region(&src, 24, &mut dst, 8, Rect::new(3, 0, 1, 2)));
        assert_eq!(dst[3], 0x0001_0203);
        assert_eq!(dst[11], 0x0001_0203);
        assert_eq!(dst[4], 0, "行尾填充不能被写脏");
    }

    #[test]
    fn copy_region_rejects_short_buffers() {
        let src = vec![0u8; 8];
        let mut dst = vec![0u32; 1];
        assert!(!copy_region(&src, 8, &mut dst, 1, Rect::new(0, 0, 4, 1)));
    }
}