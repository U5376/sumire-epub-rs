//! 内存预算分级与运行时内存控制。
//!
//! 原来源码里所有上限都是写死的桌面口径（插图 96MB / 页纹理 8 页 96MB / 字形 16384 条），
//! 放到 1GB RAM 的安卓 6 机器上会直接把进程顶到 OOM。现在按「设备档位 + 内存模式」给上限：
//! * 自动：桌面默认「均衡」（48MB 插图 / 6 页 / 64MB 页缓存 / 24MB 封面），安卓按 RAM 分档；
//! * 省内存 / 均衡 / 大内存：在「我的 → 内存控制」里随时切换，立即收紧或放宽各缓存；
//! * [`Tier::budget`] 仍保留旧桌面常量（96MB / 8 页 / 16384），供单测与高端档位复用。
//!
//! 档位判定只看两个最硬的指标：指针宽度（32 位几乎必然是低端机）与 `/proc/meminfo`
//! 的 MemTotal。读不到就保守落到低端档。

use std::sync::RwLock;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tier {
    /// 桌面：沿用历史上限。
    Desktop,
    /// 安卓中高端（64 位且 RAM >= 3GB）。
    AndroidHigh,
    /// 安卓低端（32 位或 RAM < 3GB，覆盖安卓 6/7 老机）。
    AndroidLow,
}

/// 运行时内存控制档位（保存在设置 `mem_mode`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MemMode {
    /// 自动：桌面走均衡，安卓按 RAM 档位。
    Auto,
    /// 省内存：尽量压小缓存，适合小内存机器 / 后台挂书。
    Low,
    /// 均衡：默认档，稳定占用与翻页体验折中。
    Balanced,
    /// 大内存：缓存尽量放宽，适合大内存 PC 连续快速翻页。
    High,
}

pub const MEM_MODE_COUNT: u8 = 4;

impl MemMode {
    pub fn from_u8(v: u8) -> MemMode {
        match v {
            1 => MemMode::Low,
            2 => MemMode::Balanced,
            3 => MemMode::High,
            _ => MemMode::Auto,
        }
    }
    pub fn as_u8(self) -> u8 {
        match self {
            MemMode::Auto => 0,
            MemMode::Low => 1,
            MemMode::Balanced => 2,
            MemMode::High => 3,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            MemMode::Auto => "自动",
            MemMode::Low => "省内存",
            MemMode::Balanced => "均衡",
            MemMode::High => "大内存",
        }
    }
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
    /// 书架 / 文件夹封面缓存的字节上限。
    pub cover_bytes: usize,
}

impl Tier {
    /// 历史档位口径（桌面 = 旧常量，供大内存档位与兼容单测使用）。
    pub fn budget(self) -> Budget {
        match self {
            Tier::Desktop => Budget {
                tier: Tier::Desktop,
                img_bytes: 96 << 20,
                // 大内存档：前后各 3 页窗口（7 页）+ 当前页 + 急速来回翻的旧页；16 页足够容纳。
                page_pages: 16,
                page_bytes: 384 << 20,
                glyph_masks: 16384,
                cover_bytes: 48 << 20,
            },
            Tier::AndroidHigh => Budget {
                tier: Tier::AndroidHigh,
                img_bytes: 48 << 20,
                page_pages: 8,
                page_bytes: 64 << 20,
                glyph_masks: 12288,
                cover_bytes: 16 << 20,
            },
            Tier::AndroidLow => Budget {
                tier: Tier::AndroidLow,
                img_bytes: 24 << 20,
                page_pages: 4,
                page_bytes: 32 << 20,
                glyph_masks: 6144,
                cover_bytes: 8 << 20,
            },
        }
    }
}

/// 某个档位对应的内存预算。
pub fn budget_for(tier: Tier, mode: MemMode) -> Budget {
    match mode {
        MemMode::Auto => match tier {
            // 桌面「自动」= 均衡档：页纹理按屏幕分辨率为准，1080p/1440p 下 10 页内不淘汰；
            // 安卓保持较小上限，避免移动端内存吃紧。
            Tier::Desktop => Budget {
                tier,
                img_bytes: 64 << 20,
                // 当前页 + 前后各 3 页（7 页）+ 来回翻时的旧页余量；不再 7/8 页互相挤掉。
                page_pages: 12,
                page_bytes: 192 << 20,
                glyph_masks: 8192,
                cover_bytes: 24 << 20,
            },
            Tier::AndroidHigh => Budget {
                tier,
                img_bytes: 48 << 20,
                page_pages: 8,
                page_bytes: 64 << 20,
                glyph_masks: 8192,
                cover_bytes: 16 << 20,
            },
            Tier::AndroidLow => budget_for(Tier::AndroidLow, MemMode::Low),
        },
        MemMode::Low => Budget {
            tier,
            img_bytes: 24 << 20,
            page_pages: 4,
            page_bytes: 32 << 20,
            glyph_masks: 6144,
            // 桌面 3 列书架上物理封面单张约 0.6–0.8MB：8MB 连一屏可见封面都放不下，
            // 会每帧淘汰又立刻重新投递解码（抖动 + 冷启动更慢），所以桌面省内存档保底 16MB。
            cover_bytes: match tier {
                Tier::Desktop => 16 << 20,
                _ => 8 << 20,
            },
        },
        MemMode::Balanced => match tier {
            Tier::Desktop => Budget {
                tier,
                img_bytes: 64 << 20,
                page_pages: 12,
                page_bytes: 192 << 20,
                glyph_masks: 8192,
                cover_bytes: 24 << 20,
            },
            _ => Budget {
                tier,
                img_bytes: 48 << 20,
                page_pages: 8,
                page_bytes: 64 << 20,
                glyph_masks: 8192,
                cover_bytes: 16 << 20,
            },
        },
        MemMode::High => tier.budget(),
    }
}

fn detect_tier() -> Tier {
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

static CUR: RwLock<Option<Budget>> = RwLock::new(None);
static MODE: RwLock<u8> = RwLock::new(0);

fn read_lock<T>(r: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    r.read().unwrap_or_else(|e| e.into_inner())
}
fn write_lock<T>(w: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    w.write().unwrap_or_else(|e| e.into_inner())
}

/// 初始化档位（幂等）。入口处调一次；没调过的地方走 [`current`] 的懒加载兜底。
pub fn init() {
    let mode = MemMode::from_u8(*read_lock(&MODE));
    let b = budget_for(detect_tier(), mode);
    *write_lock(&CUR) = Some(b);
}

/// 运行时切换内存控制档位：立即生效，调用方再按新上限收紧各缓存。
pub fn set_mode(mode: MemMode) {
    let old_mode = *read_lock(&MODE);
    // 已经手动切过档位时，后续 `init` 不覆盖；但允许显式再次 set_mode。
    *write_lock(&MODE) = mode.as_u8();
    let _ = old_mode;
    let b = budget_for(detect_tier(), mode);
    *write_lock(&CUR) = Some(b);
}

/// 当前设置保存的档位。
pub fn mode() -> MemMode {
    MemMode::from_u8(*read_lock(&MODE))
}

/// 当前生效的预算（按值返回，调用方可跨锁安全使用）。
pub fn current() -> Budget {
    if let Some(b) = *read_lock(&CUR) {
        return b;
    }
    let b = budget_for(detect_tier(), MemMode::from_u8(*read_lock(&MODE)));
    *write_lock(&CUR) = Some(b);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_matches_legacy_constants() {
        let b = Tier::Desktop.budget();
        assert_eq!(b.img_bytes, 96 << 20);
        // 大内存档：前后各 3 页窗口（7 页）+ 当前页 + 急速来回翻的旧页余量。
        assert_eq!(b.page_pages, 16);
        assert_eq!(b.page_bytes, 384 << 20);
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

    #[test]
    fn mem_modes_are_ordered_and_auto_is_balanced_on_desktop() {
        let low = budget_for(Tier::Desktop, MemMode::Low);
        let bal = budget_for(Tier::Desktop, MemMode::Balanced);
        let high = budget_for(Tier::Desktop, MemMode::High);
        assert!(low.img_bytes < bal.img_bytes && bal.img_bytes < high.img_bytes);
        assert!(low.page_pages < bal.page_pages && bal.page_pages < high.page_pages);
        assert!(low.cover_bytes < bal.cover_bytes && bal.cover_bytes < high.cover_bytes);
        let auto = budget_for(Tier::Desktop, MemMode::Auto);
        assert_eq!(auto.img_bytes, bal.img_bytes);
        assert_eq!(auto.page_pages, bal.page_pages);
        assert_eq!(auto.cover_bytes, bal.cover_bytes);
    }

    #[test]
    fn mem_mode_roundtrip() {
        for m in [MemMode::Auto, MemMode::Low, MemMode::Balanced, MemMode::High] {
            assert_eq!(MemMode::from_u8(m.as_u8()), m);
        }
    }
}