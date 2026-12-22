//! 纯软件帧缓冲与脏区合成。
//!
//! 这一层是路线 A 的地基：整页光栅化结果落在 [`CpuSurface`] 里，
//! 局部变化（翻页动画中间帧、浮层、状态栏）只把变化的矩形累积成 [`Rect`]，
//! 上屏时只提交这个矩形。目标是「一页静态画面 = 一次全屏拷贝」，其余帧只拷贝小块。

use std::fmt;

/// 像素矩形（左闭右开）。用 x/y/w/h 而不是 left/top/right/bottom，
/// 是为了和现有排版/绘制代码里的 `(x, y, w, h)` 口径保持一致。
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub const fn new(x: u32, y: u32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> u32 {
        self.x.saturating_add(self.w)
    }

    pub fn bottom(&self) -> u32 {
        self.y.saturating_add(self.h)
    }

    pub fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    pub fn area(&self) -> u64 {
        self.w as u64 * self.h as u64
    }

    /// 并集：两块脏区合并成一个外接矩形。
    /// 脏区数量少时，并集比逐块提交便宜（ANativeWindow 每次 lock 都是一次 buffer 轮转）。
    pub fn union(self, other: Rect) -> Rect {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let r = self.right().max(other.right());
        let b = self.bottom().max(other.bottom());
        Rect::new(x, y, r - x, b - y)
    }

    pub fn intersect(self, other: Rect) -> Option<Rect> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let r = self.right().min(other.right());
        let b = self.bottom().min(other.bottom());
        if x >= r || y >= b {
            None
        } else {
            Some(Rect::new(x, y, r - x, b - y))
        }
    }

    /// 裁到 `w × h` 的画布内，完全越界返回 `None`。
    pub fn clip(self, w: u32, h: u32) -> Option<Rect> {
        self.intersect(Rect::new(0, 0, w, h))
    }
}

impl fmt::Debug for Rect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}x{}+{}+{}", self.w, self.h, self.x, self.y)
    }
}

/// RGBA8888（预乘 alpha）软件帧缓冲，带脏区累积。
///
/// 缓冲永远是紧密排布（stride == width * 4），行距差异只在上屏那一步处理，
/// 这样光栅化代码不必关心目标缓冲的对齐。
pub struct CpuSurface {
    w: u32,
    h: u32,
    buf: Vec<u8>,
    dirty: Option<Rect>,
}

impl CpuSurface {
    pub fn new(w: u32, h: u32) -> Self {
        let mut s = Self {
            w,
            h,
            buf: Vec::new(),
            dirty: None,
        };
        s.realloc();
        s
    }

    fn realloc(&mut self) {
        let len = self.w as usize * self.h as usize * 4;
        if self.buf.len() != len {
            self.buf.resize(len, 0);
        }
    }

    /// 尺寸变化：重新分配并整屏标脏（尺寸变化时不存在「保留旧内容」的说法）。
    /// 返回是否真的发生了尺寸变化。
    pub fn resize(&mut self, w: u32, h: u32) -> bool {
        if (w, h) == (self.w, self.h) {
            return false;
        }
        self.w = w;
        self.h = h;
        self.realloc();
        self.mark_all();
        true
    }

    pub fn width(&self) -> u32 {
        self.w
    }

    pub fn height(&self) -> u32 {
        self.h
    }

    pub fn size(&self) -> (u32, u32) {
        (self.w, self.h)
    }

    pub fn rect(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }

    pub fn pixels(&self) -> &[u8] {
        &self.buf
    }

    /// 整体可变访问。保守起见整屏标脏：直接拿到 `&mut [u8]` 的调用方
    /// 可能改了任意位置，精确脏区由调用方用 [`CpuSurface::mark`] 自己覆盖。
    pub fn pixels_mut(&mut self) -> &mut [u8] {
        self.mark_all();
        &mut self.buf
    }

    /// 局部可变访问，由调用方声明脏区。
    ///
    /// 返回的视图从 `(r.x, r.y)` 起、行距仍是整幅 `stride`，但**最后一行只到
    /// `r.right()`**（长度按最后一行末尾算）。光栅化逐行写时每行最多写到
    /// `r.right()`，正好用满；若改成 `r.h * stride`，当 `r.x > 0` 且脏区贴底时
    /// 尾部会越过缓冲。
    pub fn region_mut(&mut self, r: Rect) -> Option<&mut [u8]> {
        let r = r.clip(self.w, self.h)?;
        let stride = self.w as usize * 4;
        let start = r.y as usize * stride + r.x as usize * 4;
        let len = (r.h as usize - 1) * stride + r.w as usize * 4;
        self.mark(r);
        Some(&mut self.buf[start..start + len])
    }

    pub fn fill(&mut self, color: [u8; 4]) {
        for chunk in self.buf.chunks_exact_mut(4) {
            chunk.copy_from_slice(&color);
        }
        self.mark_all();
    }

    /// 把 `r` 区域填成 `color`（只动该区域，也只标该区域）。
    pub fn fill_rect(&mut self, r: Rect, color: [u8; 4]) {
        let Some(r) = r.clip(self.w, self.h) else {
            return;
        };
        let stride = self.w as usize * 4;
        for y in r.y..r.bottom() {
            let row = y as usize * stride;
            for x in r.x..r.right() {
                let o = row + x as usize * 4;
                self.buf[o..o + 4].copy_from_slice(&color);
            }
        }
        self.mark(r);
    }

    pub fn mark(&mut self, r: Rect) {
        let Some(r) = r.clip(self.w, self.h) else {
            return;
        };
        if r.is_empty() {
            return;
        }
        self.dirty = Some(match self.dirty {
            Some(d) => d.union(r),
            None => r,
        });
    }

    pub fn mark_all(&mut self) {
        if self.w > 0 && self.h > 0 {
            self.dirty = Some(self.rect());
        }
    }

    pub fn dirty(&self) -> Option<Rect> {
        self.dirty
    }

    /// 取出脏区并清空累积（上屏后调用）。
    pub fn take_dirty(&mut self) -> Option<Rect> {
        self.dirty.take()
    }

    /// 从外部缓冲拷贝一块像素进来（翻页动画的中间帧、插图贴图都走这里）。
    /// `src_stride` 以字节计；`src` 必须能覆盖 `r` 的全部行。
    pub fn copy_from(&mut self, src: &[u8], src_stride: usize, r: Rect) -> bool {
        let Some(r) = r.clip(self.w, self.h) else {
            return false;
        };
        let need = (r.h as usize - 1) * src_stride + r.w as usize * 4;
        if src.len() < need {
            return false;
        }
        let dst_stride = self.w as usize * 4;
        for y in 0..r.h as usize {
            let s = y * src_stride + r.x as usize * 4;
            let d = (r.y as usize + y) * dst_stride + r.x as usize * 4;
            self.buf[d..d + r.w as usize * 4].copy_from_slice(&src[s..s + r.w as usize * 4]);
        }
        self.mark(r);
        true
    }

    /// 把 `r` 区域拷到外部缓冲（上屏用）。
    ///
    /// `dst_stride_bytes` 是目标每行字节数，可能大于 `dst_w * 4`（ANativeWindow 的
    /// stride 通常按 64 字节对齐）。返回实际拷贝的矩形（已按两边尺寸裁过）。
    pub fn blit_to(
        &self,
        dst: &mut [u8],
        dst_stride_bytes: usize,
        dst_w: u32,
        dst_h: u32,
        r: Rect,
    ) -> Option<Rect> {
        let r = r
            .clip(self.w, self.h)
            .and_then(|r| r.clip(dst_w, dst_h))?;
        let need = (r.h as usize - 1) * dst_stride_bytes + r.w as usize * 4;
        if dst.len() < need {
            return None;
        }
        let src_stride = self.w as usize * 4;
        for y in 0..r.h as usize {
            let s = (r.y as usize + y) * src_stride + r.x as usize * 4;
            let d = (r.y as usize + y) * dst_stride_bytes + r.x as usize * 4;
            dst[d..d + r.w as usize * 4].copy_from_slice(&self.buf[s..s + r.w as usize * 4]);
        }
        Some(r)
    }

    /// 只提交脏区。没有脏区返回 `None`（调用方据此跳过本次上屏）。
    pub fn blit_dirty_to(
        &self,
        dst: &mut [u8],
        dst_stride_bytes: usize,
        dst_w: u32,
        dst_h: u32,
    ) -> Option<Rect> {
        let r = self.dirty?;
        self.blit_to(dst, dst_stride_bytes, dst_w, dst_h, r)
    }

    /// 把脏区写进 RGB_565 的上屏缓冲（`dst` 每像素 2 字节，`dst_stride_bytes` 按字节）。
    ///
    /// 有些窗口只给 565（老机型默认格式、或 gralloc mapper 起不来时
    /// `setBuffersGeometry` 被拒），这时不能按 4 字节/像素拷：映射长度只有
    /// 一半，硬拷会写出边界。帧缓冲里的 alpha 恒为 255（不透明），
    /// 直接按 5/6/5 截位即可，不需要 alpha 混合。
    pub fn blit565_to(
        &self,
        dst: &mut [u8],
        dst_stride_bytes: usize,
        dst_w: u32,
        dst_h: u32,
        r: Rect,
    ) -> Option<Rect> {
        let r = r
            .clip(self.w, self.h)
            .and_then(|r| r.clip(dst_w, dst_h))?;
        let need = (r.h as usize - 1) * dst_stride_bytes + r.w as usize * 2;
        if dst.len() < need {
            return None;
        }
        let src_stride = self.w as usize * 4;
        for y in 0..r.h as usize {
            let s = (r.y as usize + y) * src_stride + r.x as usize * 4;
            let d = (r.y as usize + y) * dst_stride_bytes + r.x as usize * 2;
            let src = &self.buf[s..s + r.w as usize * 4];
            let out = &mut dst[d..d + r.w as usize * 2];
            for (px, o) in src.chunks_exact(4).zip(out.chunks_exact_mut(2)) {
                // 预乘 alpha 在这里不用还原：alpha 恒为 255，RGB 就是原值。
                let v = ((px[0] as u16 >> 3) << 11) | ((px[1] as u16 >> 2) << 5) | (px[2] as u16 >> 3);
                o.copy_from_slice(&v.to_ne_bytes());
            }
        }
        Some(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn union_takes_bounding_box() {
        let a = Rect::new(10, 10, 5, 5);
        let b = Rect::new(30, 40, 2, 2);
        assert_eq!(a.union(b), Rect::new(10, 10, 22, 32));
    }

    #[test]
    fn union_with_empty_is_identity() {
        let a = Rect::new(3, 4, 5, 6);
        assert_eq!(a.union(Rect::default()), a);
        assert_eq!(Rect::default().union(a), a);
    }

    #[test]
    fn clip_drops_out_of_bounds() {
        let r = Rect::new(90, 90, 30, 30);
        assert_eq!(r.clip(100, 100), Some(Rect::new(90, 90, 10, 10)));
        assert_eq!(Rect::new(100, 0, 10, 10).clip(100, 100), None);
    }

    #[test]
    fn dirty_accumulates_and_clears() {
        let mut s = CpuSurface::new(64, 64);
        s.take_dirty();
        s.mark(Rect::new(1, 1, 2, 2));
        s.mark(Rect::new(5, 5, 2, 2));
        assert_eq!(s.dirty(), Some(Rect::new(1, 1, 6, 6)));
        assert_eq!(s.take_dirty(), Some(Rect::new(1, 1, 6, 6)));
        assert_eq!(s.take_dirty(), None);
    }

    #[test]
    fn blit_respects_destination_stride() {
        let mut s = CpuSurface::new(4, 2);
        s.fill_rect(Rect::new(1, 0, 2, 2), [1, 2, 3, 4]);
        // 目标行距 32 字节（4 像素对齐 + 填充），只有 4 像素宽。
        let mut dst = vec![0u8; 32 * 2];
        let r = s.blit_to(&mut dst, 32, 4, 2, Rect::new(1, 0, 2, 2)).unwrap();
        assert_eq!(r, Rect::new(1, 0, 2, 2));
        assert_eq!(&dst[4..12], &[1, 2, 3, 4, 1, 2, 3, 4]);
        assert_eq!(&dst[36..44], &[1, 2, 3, 4, 1, 2, 3, 4]);
        assert_eq!(dst[12], 0, "行尾对齐填充不能被写脏");
    }

    #[test]
    fn blit_rejects_small_destination() {
        let s = CpuSurface::new(8, 8);
        let mut dst = vec![0u8; 4];
        assert_eq!(s.blit_to(&mut dst, 32, 8, 1, Rect::new(0, 0, 8, 8)), None);
    }

    #[test]
    fn resize_marks_whole_surface() {
        let mut s = CpuSurface::new(10, 10);
        s.take_dirty();
        assert!(s.resize(20, 30));
        assert_eq!(s.dirty(), Some(Rect::new(0, 0, 20, 30)));
        assert_eq!(s.pixels().len(), 20 * 30 * 4);
        assert!(!s.resize(20, 30));
    }

    #[test]
    fn copy_from_rejects_short_source() {
        let mut s = CpuSurface::new(4, 4);
        assert!(!s.copy_from(&[0u8; 4], 16, Rect::new(0, 0, 4, 4)));
    }

    #[test]
    fn blit565_writes_half_size_buffer() {
        // 窗口只给 RGB_565 时映射长度只有 8888 的一半，按 4 字节拷就是越界写。
        // 这里用「刚好等于 565 真实长度」的目标缓冲，验证整块区域都能写完。
        let mut s = CpuSurface::new(4, 2);
        s.fill_rect(Rect::new(0, 0, 4, 2), [0xff, 0x00, 0x00, 0xff]);
        let mut dst = vec![0u8; 4 * 2 * 2];
        let r = s
            .blit565_to(&mut dst, 4 * 2, 4, 2, Rect::new(0, 0, 4, 2))
            .expect("565 目标够长");
        assert_eq!(r, Rect::new(0, 0, 4, 2));
        // 纯红 = R 全 1（0xF800）
        assert!(dst.chunks_exact(2).all(|p| u16::from_ne_bytes([p[0], p[1]]) == 0xf800));
    }

    #[test]
    fn blit565_rejects_short_destination() {
        // 目标缓冲只够一行 565，却要写满 8 行：必须返回 None，
        // 不能偷偷越界（真机上这一步就是 SIGSEGV）。
        let s = CpuSurface::new(8, 8);
        let mut dst = vec![0u8; 8 * 2];
        assert_eq!(
            s.blit565_to(&mut dst, 8 * 2, 8, 8, Rect::new(0, 0, 8, 8)),
            None
        );
    }
}