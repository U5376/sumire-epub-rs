//! 内存预算分级。
//!
//! 原来所有上限都是写死的桌面口径（插图 96MB / 页纹理 8 页 96MB / 字形 16384 条），
//! 放到 1GB RAM 的安卓 6 机器上会直接把进程顶到 OOM。这里按「设备档位」给一套上限，
//! 桌面档位与旧常量完全一致，所以桌面行为零变化。
//!
//! 档位判定只看两个最硬的指标：指针宽度（32 位几乎必然是低端机）与 `/proc/meminfo`
//! 的 MemTotal。读不到就保守落到低端档。

use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tier {
    /// 桌面：沿用历史上限。
    Desktop,
    /// 安卓中高端（64 位且 RAM >= 3GB）。
    AndroidHigh,
    /// 安卓低端（32 位或 RAM < 3GB，覆盖安卓 6/7 老机）。
    AndroidLow,
}

#[derive(Clone, Copy, Debug)]
pub struct Budget {
    pub tier: Tier,
    /// 插图 LRU 字节上限。
    pub img_bytes: usize,
    /// 页纹理缓存的页数上限。
    pub page_pages: usize,
    /// 页纹理缓存的字节上限（RGBA）。
    pub page_bytes: usize,
    /// 字形覆盖率掩码的条目上限。
    pub glyph_masks: usize,
}

impl Tier {
    pub fn budget(self) -> Budget {
        match self {
            Tier::Desktop => Budget {
                tier: Tier::Desktop,
                img_bytes: 96 << 20,
                page_pages: 8,
                page_bytes: 96 << 20,
                glyph_masks: 16384,
            },
            Tier::AndroidHigh => Budget {
                tier: Tier::AndroidHigh,
                img_bytes: 48 << 20,
                page_pages: 6,
                page_bytes: 64 << 20,
                glyph_masks: 12288,
            },
            Tier::AndroidLow => Budget {
                tier: Tier::AndroidLow,
                img_bytes: 24 << 20,
                page_pages: 4,
                page_bytes: 32 << 20,
                glyph_masks: 6144,
            },
        }
    }
}

fn detect() -> Tier {
    if let Some(v) = std::env::var_os("SUMIRE_TIER") {
        match v.to_string_lossy().to_ascii_lowercase().as_str() {
            "desktop" => return Tier::Desktop,
            "high" => return Tier::AndroidHigh,
            "low" => return Tier::AndroidLow,
            _ => {}
        }
    }
    if !cfg!(target_os = "android") {
        return Tier::Desktop;
    }
    if std::mem::size_of::<usize>() < 8 {
        return Tier::AndroidLow;
    }
    // 安卓低端机常在 2GB 以下：/proc/meminfo 的 MemTotal 是唯一免权限就能读到的总量。
    let total_kb = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("MemTotal:"))
                .and_then(|l| l.split_whitespace().nth(1).and_then(|v| v.parse::<u64>().ok()))
        })
        .unwrap_or(0);
    if total_kb >= 3 * 1024 * 1024 {
        Tier::AndroidHigh
    } else {
        Tier::AndroidLow
    }
}

static CUR: OnceLock<Budget> = OnceLock::new();

/// 初始化档位（幂等）。入口处调一次；没调过的地方走 [`current`] 的懒加载兜底。
pub fn init() {
    CUR.get_or_init(|| detect().budget());
}

/// 当前生效的预算。
pub fn current() -> &'static Budget {
    CUR.get_or_init(|| detect().budget())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_matches_legacy_constants() {
        let b = Tier::Desktop.budget();
        assert_eq!(b.img_bytes, 96 << 20);
        assert_eq!(b.page_pages, 8);
        assert_eq!(b.page_bytes, 96 << 20);
        assert_eq!(b.glyph_masks, 16384);
    }

    #[test]
    fn low_tier_is_smaller_than_high() {
        let low = Tier::AndroidLow.budget();
        let high = Tier::AndroidHigh.budget();
        assert!(low.img_bytes < high.img_bytes);
        assert!(low.page_pages < high.page_pages);
        assert!(low.page_bytes < high.page_bytes);
        assert!(low.glyph_masks < high.glyph_masks);
    }
}