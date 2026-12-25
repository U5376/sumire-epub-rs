//! 分页（1:1 移植 `reader_view.py` 的 `_paginate` / `page_tops` / `page_of_y`）。
//!
//! 要点：只放整行；每页页首页底各留 pad；单行高于一页时独占一页（不死循环）；
//! 结果按 `(height, pad)` 缓存。

use std::sync::Arc;

use super::Layout;

fn bisect_right_usize(arr: &[usize], v: usize) -> usize {
    let mut lo = 0usize;
    let mut hi = arr.len();
    while lo < hi {
        let mid = (lo + hi) / 2;
        if arr[mid] <= v {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

impl Layout {
    /// 页边距：页首上方与页底下方各留 pad（不超过页高 1/4）。
    pub fn page_pad(&self, height: f32, pad: f32) -> f32 {
        if pad <= 0.0 {
            0.0
        } else {
            pad.min(height / 4.0)
        }
    }

    /// 切页核心：返回 `[(行首下标, 行尾下标(不含))]`。
    /// 页边距按「墨迹到页边的距离」量：页首留白量到首行墨迹上缘，
    /// 页底留白量到末行墨迹下缘。早先量的是行盒（行盒顶上方还压着半个行距的空隙），
    /// 页顶就永远比左右多出那半截，看着上下比左右宽一档。
    fn paginate(&self, height: f32, pad: f32) -> Arc<Vec<(usize, usize)>> {
        if height <= 1.0 || self.lines.is_empty() {
            return Arc::new(Vec::new());
        }
        let pad = self.page_pad(height, pad);
        let limit_h = (height - 2.0 * pad).max(1.0);
        let cached = {
            let g = self.page_cache.lock().unwrap_or_else(|e| e.into_inner());
            g.as_ref().and_then(|(h, p, r)| {
                if *h == height && *p == pad {
                    Some(r.clone())
                } else {
                    None
                }
            })
        };
        if let Some(r) = cached {
            return r;
        }
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        let n = self.lines.len();
        let mut i = 0usize;
        while i < n {
            let base = self.lines[i].ink_top.unwrap_or(self.lines[i].y_top);
            let limit = base + limit_h;
            let mut j = i + 1;
            while j < n {
                let l = &self.lines[j];
                let bottom = l.ink_bottom.unwrap_or(l.y_top + l.height);
                if bottom > limit {
                    break;
                }
                j += 1;
            }
            ranges.push((i, j));
            i = j;
        }
        let arc = Arc::new(ranges);
        *self.page_cache.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((height, pad, arc.clone()));
        arc
    }

    /// 各页的行下标区间（页模式只绘制当前页的行，下一页首行不会露进上一页视口）。
    pub fn page_line_ranges(&self, height: f32, pad: f32) -> Arc<Vec<(usize, usize)>> {
        self.paginate(height, pad)
    }

    /// 按首行墨迹上缘切页，返回每页的滚动位置（= 页首墨迹上缘上方 pad）。
    pub fn page_tops(&self, height: f32, pad: f32) -> Vec<f32> {
        let p = self.page_pad(height, pad);
        self.paginate(height, pad)
            .iter()
            .map(|r| {
                let l = &self.lines[r.0];
                let top = l.ink_top.unwrap_or(l.y_top);
                (top - p).max(0.0)
            })
            .collect()
    }

    /// 指定页的滚动位置（单页 O(1) 取，不再为查一页分配整章 page_tops 数组）。
    pub fn page_top_at(&self, page: usize, height: f32, pad: f32) -> Option<f32> {
        let p = self.page_pad(height, pad);
        let ranges = self.paginate(height, pad);
        let r = ranges.get(page)?;
        let l = self.lines.get(r.0)?;
        let top = l.ink_top.unwrap_or(l.y_top);
        Some((top - p).max(0.0))
    }

    /// 按画布 y 坐标定位所在页（按行下标归属，与 page_tops 的滚动位置同口径）。
    pub fn page_of_y(&self, y: f32, height: f32, pad: f32) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        let ranges = self.paginate(height, pad);
        if ranges.is_empty() {
            return 0;
        }
        let li = self.line_index_at_y(y).unwrap_or(0);
        let starts: Vec<usize> = ranges.iter().map(|r| r.0).collect();
        let p = bisect_right_usize(&starts, li).saturating_sub(1);
        p.min(ranges.len() - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Line, StyleMap};
    use std::sync::Arc;

    fn layout_of(count: usize, line_h: f32) -> Layout {
        let mut lines = Vec::with_capacity(count);
        let mut y = 0.0f32;
        for i in 0..count {
            let mut l = Line::default();
            l.index = i;
            l.y_top = y;
            l.height = line_h;
            y += line_h;
            lines.push(l);
        }
        Layout::new(lines, 15.0, Arc::new(StyleMap::new()))
    }

    /// 每页只放整行：除"单行高于一页"的独占页外，行底不得越过页底 pad 线。
    #[test]
    fn pages_never_cut_lines() {
        let lay = layout_of(200, 21.85);
        for height in [320.0f32, 480.0, 700.0, 1000.0] {
            let pad = lay.page_pad(height, 28.0);
            let limit_h = (height - 2.0 * pad).max(1.0);
            let ranges = lay.page_line_ranges(height, 28.0);
            assert!(!ranges.is_empty());
            for &(a, b) in ranges.iter() {
                assert!(b > a);
                let limit = lay.lines[a].y_top + limit_h;
                for i in a..b {
                    if i == a {
                        continue;
                    }
                    assert!(
                        lay.lines[i].y_top + lay.lines[i].height <= limit + 1e-3,
                        "行 {i} 越过页底: height={height}"
                    );
                }
            }
        }
    }

    /// 分页必须连续覆盖全部行，不重不漏。
    #[test]
    fn pages_cover_all_lines() {
        let lay = layout_of(57, 21.85);
        let ranges = lay.page_line_ranges(640.0, 28.0);
        let mut next = 0usize;
        for &(a, b) in ranges.iter() {
            assert_eq!(a, next);
            next = b;
        }
        assert_eq!(next, lay.lines.len());
    }

    /// page_tops 单调递增，且等于"页首行顶 - pad"。
    #[test]
    fn page_tops_are_monotonic() {
        let lay = layout_of(120, 21.85);
        let pad = lay.page_pad(700.0, 28.0);
        let tops = lay.page_tops(700.0, 28.0);
        let ranges = lay.page_line_ranges(700.0, 28.0);
        for k in 0..tops.len() {
            let expect = (lay.lines[ranges[k].0].y_top - pad).max(0.0);
            assert!((tops[k] - expect).abs() < 1e-3);
            if k > 0 {
                assert!(tops[k] > tops[k - 1]);
            }
        }
    }

    /// 超高行独占一页，不会死循环。
    #[test]
    fn oversize_line_gets_own_page() {
        let mut lines = Vec::new();
        for i in 0..6 {
            let mut l = Line::default();
            l.index = i;
            l.y_top = i as f32 * 400.0;
            l.height = 400.0;
            lines.push(l);
        }
        let lay = Layout::new(lines, 15.0, Arc::new(StyleMap::new()));
        let ranges = lay.page_line_ranges(300.0, 28.0);
        assert_eq!(ranges.len(), 6);
        for &(a, b) in ranges.iter() {
            assert_eq!(b - a, 1);
        }
    }

    /// 按 y 定位页与 page_tops 同口径：页首行顶一定落在本页。
    #[test]
    fn page_of_y_matches_tops() {
        let lay = layout_of(100, 21.85);
        let (h, pad) = (700.0f32, 28.0f32);
        let tops = lay.page_tops(h, pad);
        for (k, &t) in tops.iter().enumerate() {
            let p = lay.page_of_y(t + lay.page_pad(h, pad) + 1.0, h, pad);
            assert_eq!(p, k);
        }
    }

    /// 页顶 / 页底留白按墨迹算：行盒上下各多出的那半截行距（以及字身 descent）
    /// 不进页边距，页顶与页底的墨迹留白都正好等于 pad，与左右边距同口径。
    #[test]
    fn ink_margins_equal_pad() {
        let (line_h, lead, desc) = (21.85f32, 2.8f32, 2.0f32);
        let mut lines = Vec::new();
        let mut y = 30.0f32;
        for i in 0..80 {
            let mut l = Line::default();
            l.index = i;
            l.y_top = y;
            l.height = line_h;
            l.ink_top = Some(y + lead);
            l.ink_bottom = Some(y + line_h - lead - desc);
            y += line_h;
            lines.push(l);
        }
        let lay = Layout::new(lines, 15.0, Arc::new(StyleMap::new()));
        let (h, pad) = (700.0f32, 30.0f32);
        let p = lay.page_pad(h, pad);
        let tops = lay.page_tops(h, pad);
        let ranges = lay.page_line_ranges(h, pad);
        assert_eq!(tops.len(), ranges.len());
        for k in 0..tops.len() {
            let first = &lay.lines[ranges[k].0];
            let gap_top = first.ink_top.unwrap() - tops[k];
            assert!((gap_top - p).abs() < 1e-3, "页顶墨迹留白 {gap_top} != {p}");
            let last = &lay.lines[ranges[k].1 - 1];
            if ranges[k].1 - 1 > ranges[k].0 {
                let gap_bottom = h - (last.ink_bottom.unwrap() - tops[k]);
                assert!(gap_bottom >= p - 1e-3, "页底墨迹留白 {gap_bottom} < {p}");
                // 末页后面没有行了，页底留白自然可以更大。
                if k + 1 < tops.len() {
                    assert!(
                        gap_bottom < p + line_h,
                        "页底还能再放一行却提前切页：{gap_bottom}"
                    );
                }
            }
        }
    }
}
