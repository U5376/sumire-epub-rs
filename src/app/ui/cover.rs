//! 书架 / 文件夹封面缓存：按字节设预算、最久未用淘汰，并支持后台线程预解码。
//!
//! 旧实现是 UI 线程上的 `HashMap` + 160 条硬上限：封面按 `路径@物理宽x高` 缓存，
//! 同一个显示尺寸已命中时很轻，但切换到另一种格子尺寸 / 从文件夹页回主书架时，
//! 缺的那张会当场同步读 JPEG + 解码缩放，一帧里赶上好几张就明显卡顿。
//!
//! 现在：
//! * 条目按 `Pic` 实际字节计费，总占用跟着内存档位走（省内存 8MB / 均衡 24MB / 大内存 48MB），
//!   内存占用不再随浏览过的封面数量一路涨；
//! * 缺目标尺寸时先从同路径已缓存的较大版本在内存里快速缩放（不再读盘解 JPEG）；
//! * 打开文件夹 / 滚动主书架时把下一批需要的封面投给一个后台线程预解码，
//!   回到主书架时命中的是现成位图。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, OnceLock};

use crate::ui::Pic;

struct Entry {
    /// `None` 表示确认没有封面（避免每帧反复读盘重试）。
    pic: Option<Arc<Pic>>,
    bytes: usize,
    tick: u64,
}

struct Shared {
    map: HashMap<String, Entry>,
    bytes: usize,
    tick: u64,
    pending: HashSet<String>,
    /// 每次有新封面写入缓存时递增：UI 用它与上次绘制时的序号比较，确保后台解码完成后一定补一帧。
    done_seq: u64,
    /// `clear()` / 删除书籍时递增；旧任务交付时若代数不一致直接丢弃。
    gen: u64,
}

struct Job {
    shared: Arc<Mutex<Shared>>,
    gen: u64,
    key: String,
    file: PathBuf,
    /// 原书路径：封面缓存还没生成时由后台线程补提取，不在 UI 帧里开 EPUB。
    book: PathBuf,
    tw: u32,
    th: u32,
}

fn sender() -> &'static Sender<Job> {
    static TX: OnceLock<Sender<Job>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = channel::<Job>();
        // 冷启动一屏十几张封面：单线程串行解码出图慢，开 2–4 个解码 worker 并行。
        // 共享一个 Receiver（取任务只持锁极短时间，解码本身不持锁）。
        let workers = if cfg!(target_os = "android") {
            2
        } else {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(2)
                .clamp(2, 4)
        };
        let rx = Arc::new(Mutex::new(rx));
        for i in 0..workers {
            let rx = rx.clone();
            let _ = std::thread::Builder::new()
                .name(format!("sumire-cover-{i}"))
                .spawn(move || {
                    loop {
                        let job = {
                            let g = lock(&rx);
                            g.recv()
                        };
                        let Ok(j) = job else { break };
                        // 切换页面 / 开书时 cancel_pending() 会递增 gen：旧任务直接跳过，
                        // 连读文件 / 解 JPEG 都不做，避免离开书架后后台还在白耗 CPU。
                        if lock(&j.shared).gen != j.gen {
                            continue;
                        }
                        let mut bytes = std::fs::read(&j.file).ok();
                        if bytes.is_none() && crate::library::ensure_cover(&j.book) {
                            bytes = std::fs::read(&j.file).ok();
                        }
                        if lock(&j.shared).gen != j.gen {
                            continue;
                        }
                        let pic = bytes
                            .as_deref()
                            .and_then(|b| Pic::decode_cover(b, j.tw.max(1), j.th.max(1)))
                            .map(Arc::new);
                        let mut g = lock(&j.shared);
                        if g.gen == j.gen {
                            g.pending.remove(&j.key);
                            put_locked(&mut g, j.key, pic, budget());
                        }
                    }
                });
        }
        tx
    })
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn budget() -> usize {
    crate::budget::current().cover_bytes.max(1)
}

fn pic_bytes(p: &Option<Arc<Pic>>) -> usize {
    p.as_ref().map(|p| p.data.len()).unwrap_or(0)
}

fn trim_locked(g: &mut Shared, budget: usize) {
    // 条目数通常只有几十到一两百，线性找最旧的一批足够便宜。
    while g.bytes > budget || g.map.len() > 320 {
        let Some(old) = g.map.iter().min_by_key(|(_, e)| e.tick).map(|(k, _)| k.clone()) else {
            break;
        };
        if let Some(e) = g.map.remove(&old) {
            g.bytes = g.bytes.saturating_sub(e.bytes);
        }
    }
}

fn put_locked(g: &mut Shared, key: String, pic: Option<Arc<Pic>>, budget: usize) {
    g.pending.remove(&key);
    g.tick += 1;
    let tick = g.tick;
    if let Some(e) = g.map.get_mut(&key) {
        // 已有图时不让后来的「无图」覆盖；同尺寸重复结果只刷新使用时间。
        if e.pic.is_none() && pic.is_some() {
            g.bytes = g.bytes.saturating_sub(e.bytes) + pic_bytes(&pic);
            e.pic = pic;
            e.bytes = pic_bytes(&e.pic);
        }
        e.tick = tick;
        trim_locked(g, budget);
        g.done_seq = g.done_seq.wrapping_add(1);
        return;
    }
    let bytes = pic_bytes(&pic);
    g.bytes += bytes;
    g.map.insert(key, Entry { pic, bytes, tick });
    trim_locked(g, budget);
    g.done_seq = g.done_seq.wrapping_add(1);
}

/// 书架封面缓存句柄（内部 `Arc<Mutex<_>>`，后台解码线程共享同一份）。
pub struct CoverCache {
    shared: Arc<Mutex<Shared>>,
}

impl Default for CoverCache {
    fn default() -> Self {
        Self::new()
    }
}

impl CoverCache {
    pub fn new() -> Self {
        CoverCache {
            shared: Arc::new(Mutex::new(Shared {
                map: HashMap::new(),
                bytes: 0,
                tick: 0,
                pending: HashSet::new(),
                done_seq: 0,
                gen: 0,
            })),
        }
    }

    /// 精确命中返回 `Some(Option<Pic>)`；未命中返回 `None`（与「确认无封面」区分）。
    pub fn get(&self, key: &str) -> Option<Option<Arc<Pic>>> {
        let mut g = lock(&self.shared);
        g.tick += 1;
        let t = g.tick;
        let e = g.map.get_mut(key)?;
        e.tick = t;
        Some(e.pic.clone())
    }

    /// 取同书任意尺寸的已缓存封面：优先最接近目标面积的那张，供窗口缩放 / 切文件夹时
    /// 先顶替显示（由 `draw_pic` 临时等比缩放），后台再按新尺寸解码一次。
    pub fn get_any(&self, prefix: &str, tw: u32, th: u32) -> Option<Arc<Pic>> {
        let target = tw.max(1) as u64 * th.max(1) as u64;
        let g = lock(&self.shared);
        let mut best: Option<(u64, Arc<Pic>)> = None;
        for (k, e) in g.map.iter() {
            if !k.starts_with(prefix) {
                continue;
            }
            let Some(p) = &e.pic else { continue };
            let area = p.w as u64 * p.h as u64;
            let diff = area.abs_diff(target);
            if best.as_ref().map_or(true, |(d, _)| diff < *d) {
                best = Some((diff, p.clone()));
            }
        }
        best.map(|(_, p)| p)
    }

    pub fn put(&self, key: String, pic: Option<Arc<Pic>>) {
        let budget = budget();
        let mut g = lock(&self.shared);
        put_locked(&mut g, key, pic, budget);
    }

    /// 是否还有封面在后台队列 / 解码中（`needs_frame` 用它驱动红点刷新）。
    pub fn has_pending(&self) -> bool {
        !lock(&self.shared).pending.is_empty()
    }

    /// 这个键是否既不在缓存里、也不在排队里：绘制路径先查它，避免每帧重复解析封面文件路径。
    pub fn needs(&self, key: &str) -> bool {
        let g = lock(&self.shared);
        !g.map.contains_key(key) && !g.pending.contains(key)
    }

    /// 缓存写入序号：后台解码完成会递增，UI 据此补一帧显示新图。
    pub fn done_seq(&self) -> u64 {
        lock(&self.shared).done_seq
    }

    /// 投递一张后台解码任务；已缓存或已在排队则跳过。
    pub fn schedule(&self, key: String, file: &Path, book: &Path, tw: u32, th: u32) {
        let (gen, shared) = {
            let mut g = lock(&self.shared);
            if g.map.contains_key(&key) || g.pending.contains(&key) {
                return;
            }
            g.pending.insert(key.clone());
            (g.gen, self.shared.clone())
        };
        let job = Job {
            shared: shared.clone(),
            gen,
            key: key.clone(),
            file: file.to_path_buf(),
            book: book.to_path_buf(),
            tw,
            th,
        };
        if sender().send(job).is_err() {
            let mut g = lock(&shared);
            g.pending.remove(&key);
        }
    }

    /// 离开书架 / 进入阅读时调用：丢弃还没开始的封面任务并清空 pending 名单，
/// 连带让队列里旧代数任务在后台线程直接跳过（不读盘、不解码）。
    pub fn cancel_pending(&self) {
        let mut g = lock(&self.shared);
        g.pending.clear();
        g.gen = g.gen.wrapping_add(1);
    }

    /// 依据当前内存档位立即淘汰超额条目（切换「内存控制」时调用）。
    pub fn trim(&self) {
        let budget = budget();
        let mut g = lock(&self.shared);
        trim_locked(&mut g, budget);
    }

    pub fn clear(&self) {
        let mut g = lock(&self.shared);
        g.map.clear();
        g.bytes = 0;
        g.pending.clear();
        g.gen = g.gen.wrapping_add(1);
    }

    /// 删除某些书籍前缀对应的缓存（移除书籍 / 换封面）。
    pub fn retain(&self, mut f: impl FnMut(&str) -> bool) {
        let mut g = lock(&self.shared);
        let mut total = 0usize;
        g.map.retain(|k, e| {
            let keep = f(k);
            if keep {
                total += e.bytes;
            }
            keep
        });
        g.bytes = total;
    }

    pub fn usage(&self) -> (usize, usize) {
        let g = lock(&self.shared);
        (g.bytes, g.map.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_evicts_by_bytes_and_keeps_recent() {
        let c = CoverCache::new();
        // 大图若干张：预算按当前档位（至少 8MB）算，测试里直接塞超预算的大 Pic。
        let n = (budget() / (1024 * 1024)) + 2;
        for i in 0..n {
            let pic = Arc::new(Pic::solid(1024, 1024, [255, 0, 0, 255]));
            c.put(format!("p{i}@1024x1024"), Some(pic));
        }
        let (bytes, _) = c.usage();
        assert!(bytes <= budget(), "bytes={bytes} budget={}", budget());
    }

    #[test]
    fn any_hit_picks_nearest_cached_cover() {
        let c = CoverCache::new();
        let small = Arc::new(Pic::solid(150, 210, [10, 20, 30, 255]));
        let big = Arc::new(Pic::solid(300, 420, [10, 20, 30, 255]));
        c.put("a.epub@150x210".to_string(), Some(small));
        c.put("a.epub@300x420".to_string(), Some(big));
        let hit = c.get_any("a.epub@", 290, 400).expect("should find variant");
        assert_eq!((hit.w, hit.h), (300, 420));
        let hit2 = c.get_any("a.epub@", 160, 220).expect("should find variant");
        assert_eq!((hit2.w, hit2.h), (150, 210));
        assert!(c.get_any("other.epub@", 300, 420).is_none());
    }
}