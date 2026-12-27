//! 书架：扫描书库目录、导入拖入的 EPUB、记录排序与打开时间。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::epub::Book;
use crate::settings::books_dir;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortMode {
    Recent,
    Title,
    Added,
    Manual,
}

impl SortMode {
    pub fn name(self) -> &'static str {
        match self {
            SortMode::Recent => "最近阅读",
            SortMode::Title => "书名",
            SortMode::Added => "添加时间",
            SortMode::Manual => "手动",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            SortMode::Recent => "recent",
            SortMode::Title => "title",
            SortMode::Added => "added",
            SortMode::Manual => "manual",
        }
    }

    pub fn parse(v: &str) -> SortMode {
        match v {
            "title" => SortMode::Title,
            "added" => SortMode::Added,
            "manual" => SortMode::Manual,
            _ => SortMode::Recent,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub title: String,
    pub creator: String,
    pub id: String,
    /// 章节数（书架信息展示用，当前 UI 未显示）。
    #[allow(dead_code)]
    pub chapters: usize,
    pub added: u64,
    pub last: u64,
    pub order: usize,
    pub folder: Option<String>,
}

/// 书架文件夹（用户把书拖到一起合并出来的分组）。书本身仍在 `entries` 里，
/// 只是被文件夹收纳后不再在书架顶层单独占格。
#[derive(Clone, Debug, Default)]
pub struct Folder {
    pub name: String,
    pub paths: Vec<PathBuf>,
    /// 文件夹内是否被用户手动拖拽调整过顺序（为 true 时按 `paths` 顺序显示，
    /// 否则跟随主书架当前排序模式）。
    pub custom: bool,
}

#[derive(Clone, Debug, Default)]
struct Meta {
    added: u64,
    last: u64,
    order: usize,
}

#[derive(Clone)]
pub struct Library {
    pub entries: Vec<Entry>,
    pub folders: Vec<Folder>,
    pub sort: SortMode,
    /// 主书架是否在当前排序模式的基础上叠加过手动拖拽顺序
    /// （拖拽换位只置这个标记，不改 `sort` 排序模式）。
    pub custom: bool,
    /// 主书架顶层条目顺序（文件夹与未收纳的书混排）：`F:文件夹名` / `B:书路径`。
    pub top: Vec<String>,
    meta: HashMap<String, Meta>,
}

impl Default for Library {
    fn default() -> Self {
        Library {
            entries: Vec::new(),
            folders: Vec::new(),
            sort: SortMode::Recent,
            custom: false,
            top: Vec::new(),
            meta: HashMap::new(),
        }
    }
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 外部引用清单：导入不拷贝 EPUB，只在这里登记原文件的绝对路径。
/// 每行 `分组名<TAB>绝对路径`，分组名为空表示不归类。
fn read_refs() -> Vec<(Option<String>, PathBuf)> {
    let mut out = Vec::new();
    let txt = crate::settings::store_read("refs");
    for line in txt.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let (g, p) = match line.split_once('\t') {
            Some((g, p)) => (g.trim(), p),
            None => ("", line),
        };
        if p.is_empty() {
            continue;
        }
        out.push((
            if g.is_empty() {
                None
            } else {
                Some(g.to_string())
            },
            PathBuf::from(p),
        ));
    }
    out
}

fn write_refs(v: &[(Option<String>, PathBuf)]) -> bool {
    let mut txt = String::new();
    for (g, p) in v {
        txt.push_str(g.as_deref().unwrap_or(""));
        txt.push('\t');
        txt.push_str(&p.to_string_lossy());
        txt.push('\n');
    }
    crate::settings::store_write("refs", &txt);
    true
}

/// 文件夹清单：每行 `文件夹名<TAB>路径1<TAB>路径2...`。
fn read_folders() -> Vec<Folder> {
    let mut out: Vec<Folder> = Vec::new();
    let txt = crate::settings::store_read("folders");
    for line in txt.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let mut it = line.split('\t');
        let name = it.next().unwrap_or("").trim().to_string();
        if name.is_empty() {
            continue;
        }
        let mut custom = false;
        let mut paths: Vec<PathBuf> = Vec::new();
        for p in it {
            if p == "*" {
                custom = true;
                continue;
            }
            if !p.is_empty() {
                paths.push(PathBuf::from(p));
            }
        }
        if !paths.is_empty() {
            out.push(Folder { name, paths, custom });
        }
    }
    out
}

fn write_folders(v: &[Folder]) -> bool {
    let mut txt = String::new();
    for f in v {
        if f.paths.is_empty() {
            continue;
        }
        txt.push_str(&f.name);
        if f.custom {
            txt.push_str("\t*");
        }
        for p in &f.paths {
            txt.push('\t');
            txt.push_str(&p.to_string_lossy());
        }
        txt.push('\n');
    }
    crate::settings::store_write("folders", &txt);
    true
}

/// 元数据 / 封面的键。
///
/// 书库目录内的书用文件名（保持 `library.txt` 里已有记录的格式不变）；
/// 外部引用的书用完整路径——不同目录下的同名 EPUB 必须能区分开。
/// `library.txt` 以 `|` 分隔，Windows 路径不会含它；Linux 上文件名含 `|` 时
/// 只会让该书丢掉阅读记录，不影响其它书。
pub(crate) fn file_key(p: &Path) -> String {
    if p.starts_with(books_dir()) {
        p.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default()
    } else {
        p.to_string_lossy().to_string()
    }
}

/// 去掉 EPUB 书名的 `.epub` 后缀（只用于旧缓存迁移时猜旧文件名，新缓存不再使用书名）。
fn strip_epub_ext(name: &str) -> &str {
    if name.len() >= 5 && name[name.len() - 5..].eq_ignore_ascii_case(".epub") {
        &name[..name.len() - 5]
    } else {
        name
    }
}

fn path_hash(p: &Path) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in p.to_string_lossy().as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// 64 位路径摘要：封面索引表只存摘要，不存长书名 / 奇怪符号。
fn path_key64(p: &Path) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in p.to_string_lossy().as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

struct CoverIndex {
    map: HashMap<String, u32>,
    next: u32,
    loaded: bool,
}

fn cover_index_state() -> &'static std::sync::Mutex<CoverIndex> {
    static STATE: std::sync::OnceLock<std::sync::Mutex<CoverIndex>> = std::sync::OnceLock::new();
    STATE.get_or_init(|| {
        std::sync::Mutex::new(CoverIndex {
            map: HashMap::new(),
            next: 1,
            loaded: false,
        })
    })
}

fn cover_index_path() -> PathBuf {
    crate::settings::covers_dir().join("index.txt")
}

/// 取（或分配）一本书的封面索引号：封面文件统一叫 `<索引>.webp`。
///
/// 不再用书名当缓存名：超长书名、emoji/标点/保留字符、重名目录下的外部书都只对应
/// 一个纯数字索引，真实路径只以 64 位摘要形式存在 `covers/index.txt` 里。
fn cover_index_of(p: &Path) -> u32 {
    let mut g = cover_index_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !g.loaded {
        g.loaded = true;
        if let Ok(txt) = fs::read_to_string(cover_index_path()) {
            for line in txt.lines() {
                let Some((idx, key)) = line.split_once('\t') else { continue };
                if let (Ok(i), false) = (idx.trim().parse::<u32>(), key.is_empty()) {
                    g.map.insert(key.trim().to_string(), i);
                    if i >= g.next {
                        g.next = i + 1;
                    }
                }
            }
        }
    }
    let key = path_key64(p);
    if let Some(&idx) = g.map.get(&key) {
        return idx;
    }
    let idx = g.next.max(1);
    g.next = idx + 1;
    g.map.insert(key.clone(), idx);
    let dir = crate::settings::covers_dir();
    let _ = fs::create_dir_all(&dir);
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(cover_index_path())
    {
        use std::io::Write;
        let _ = writeln!(f, "{idx}\t{key}");
    }
    idx
}

/// 封面缓存文件名：纯索引 `<数字>.webp`（不暴露书名、不会有双重后缀）。
fn cover_file_name(p: &Path) -> String {
    format!("{}.webp", cover_index_of(p))
}

/// 封面缓存文件位置：数据目录 `covers/<索引>.webp`。
pub fn cover_file(p: &Path) -> PathBuf {
    crate::settings::covers_dir().join(cover_file_name(p))
}

/// 自定义封面的标记文件（和封面缓存同目录）：带这个标记的封面是用户自己设的，
/// 封面缓存升级时不能当垃圾清掉。
fn cover_custom_mark(p: &Path) -> PathBuf {
    crate::settings::covers_dir().join(format!("{}.custom", cover_file_name(p)))
}

/// 封面缓存版本：v5 起统一为 `<索引>.webp`（真实路径只映射在 `index.txt`）。
const COVER_CACHE_VER: &str = ".cover-v5";
const COVER_CACHE_V4: &str = ".cover-v4";

fn is_indexed_cover_name(name: &str) -> bool {
    let stem = name
        .strip_suffix(".webp.custom")
        .or_else(|| name.strip_suffix(".webp"));
    matches!(stem, Some(s) if !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
}

fn move_cover_file(from: &Path, to: &Path) {
    if from == to || !from.exists() {
        return;
    }
    if to.exists() {
        let _ = fs::remove_file(from);
        return;
    }
    if fs::rename(from, to).is_err() {
        if let Ok(bytes) = fs::read(from) {
            if fs::write(to, bytes).is_ok() {
                let _ = fs::remove_file(from);
            }
        }
    }
}

/// 启动时迁移旧封面缓存到索引命名：
/// 已知书籍（books/ 下的 EPUB + refs.txt 的外部引用）按旧命名规则找到原封面 / 自定义标记，
/// 改名为 `<索引>.webp`；其余残留的旧文件（含 `.epub.webp` / 超长书名文件）一并清掉。
pub fn migrate_cover_cache() {
    let dir = crate::settings::covers_dir();
    let _ = fs::create_dir_all(&dir);
    let marker = dir.join(COVER_CACHE_VER);
    if marker.exists() {
        return;
    }
    let mut paths: Vec<PathBuf> = Vec::new();
    if let Ok(rd) = fs::read_dir(books_dir()) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file()
                && p.extension()
                    .and_then(|x| x.to_str())
                    .is_some_and(|x| x.eq_ignore_ascii_case("epub"))
            {
                paths.push(p);
            }
        }
    }
    for (_, p) in read_refs() {
        if !paths.iter().any(|q| q == &p) {
            paths.push(p);
        }
    }
    for p in &paths {
        let raw = p
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let stem = strip_epub_ext(&raw);
        let stem = if stem.is_empty() { raw.as_str() } else { stem };
        let h = path_hash(p);
        let mut bases: Vec<String> = Vec::new();
        if p.starts_with(books_dir()) {
            bases.push(stem.to_string());
            if raw != stem {
                bases.push(raw.to_string());
            }
        } else {
            bases.push(format!("{stem}-{h:08x}"));
            bases.push(format!("{raw}-{h:08x}"));
            bases.push(raw.clone());
        }
        let idx = cover_index_of(p);
        let target = dir.join(format!("{idx}.webp"));
        let target_custom = dir.join(format!("{idx}.webp.custom"));
        if !target.exists() {
            for b in &bases {
                let cand = dir.join(format!("{b}.webp"));
                if cand.exists() {
                    move_cover_file(&cand, &target);
                    break;
                }
                let legacy = dir.join(b);
                if legacy.exists() {
                    move_cover_file(&legacy, &target);
                    break;
                }
            }
        }
        if !target_custom.exists() {
            for b in &bases {
                for cand in [format!("{b}.webp.custom"), format!("{b}.custom")] {
                    let c = dir.join(&cand);
                    if c.exists() {
                        move_cover_file(&c, &target_custom);
                        break;
                    }
                }
                if target_custom.exists() {
                    break;
                }
            }
        }
    }
    if let Ok(rd) = fs::read_dir(&dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name == "index.txt" || name.starts_with(".cover-") || is_indexed_cover_name(&name) {
                continue;
            }
            let _ = fs::remove_file(e.path());
        }
    }
    let _ = fs::remove_file(dir.join(COVER_CACHE_V4));
    let _ = fs::write(&marker, b"5");
}

/// 把一本书的封面转成母版尺寸的 WebP 存进 covers 目录；真的写入了新文件才返回 true。
/// 已有封面（用户自定义的优先）就跳过：重复转码只会白白多读一次盘。
pub fn ensure_cover(p: &Path) -> bool {
    let dst = cover_file(p);
    if dst.exists() {
        return false;
    }
    let bytes = match Book::open(p).ok().and_then(|b| b.cover_bytes()) {
        Some(b) => b,
        None => return false,
    };
    let webp = match crate::importer::encode_cover(&bytes) {
        Some(v) => v,
        None => return false,
    };
    if let Some(dir) = dst.parent() {
        let _ = fs::create_dir_all(dir);
    }
    fs::write(&dst, &webp).is_ok()
}

/// 把一本书登记进书架：**不拷贝原文件**，只在引用清单里记下它的路径与分组。
///
/// 封面照旧转成缩略图存进 covers（那只是一份缓存，不动用户的原始文件）。
/// 返回书架里的路径（即原文件路径）；不是 EPUB 或文件不存在时返回 None。
pub fn import_file(src: &Path, group: Option<&str>) -> Option<PathBuf> {
    if !is_epub(src) || !src.is_file() {
        return None;
    }
    // 扫描 / 对话框给的都是绝对路径，但用户手填的可能是相对路径：
    // 书架要长期记住这个位置，必须存绝对路径。
    let src = fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
    let folder = group
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .map(|g| g.to_string());
    // 书库目录里的书不用登记：`scan` 直接扫得到。
    if !src.starts_with(books_dir()) {
        let mut refs = read_refs();
        refs.retain(|(_, p)| p != &src);
        refs.push((folder, src.clone()));
        write_refs(&refs);
    }
    ensure_cover(&src);
    Some(src)
}

/// 用一张图片替换书的封面；成功返回 true。
pub fn set_cover(p: &Path, src: &Path) -> bool {
    let bytes = match fs::read(src) {
        Ok(b) => b,
        Err(_) => return false,
    };
    // 统一转成 WebP 缩略图：自定义封面同样进 covers 目录，
    // 书架不必为了显示一格封面去解一张几 MB 的原图。
    let webp = match crate::importer::encode_cover(&bytes) {
        Some(v) => v,
        None => return false,
    };
    let dst = cover_file(p);
    if let Some(dir) = dst.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if fs::write(&dst, &webp).is_ok() {
        let _ = fs::write(cover_custom_mark(p), b"1");
        true
    } else {
        false
    }
}

impl Library {
    pub fn scan() -> Library {
        // 封面母版格式升级（v2：保留原比例）：旧缓存清掉，后面按需重新从 EPUB 提取。
        migrate_cover_cache();
        let mut meta: HashMap<String, Meta> = HashMap::new();
        let mut sort = SortMode::Recent;
        let mut custom = false;
        let mut top: Vec<String> = Vec::new();
        let txt = crate::settings::store_read("library");
        {
            for line in txt.lines() {
                if let Some(rest) = line.strip_prefix("sort=") {
                    sort = SortMode::parse(rest.trim());
                    continue;
                }
                if let Some(rest) = line.strip_prefix("custom=") {
                    let v = rest.trim();
                    custom = v == "1" || v == "true";
                    continue;
                }
                if let Some(rest) = line.strip_prefix("top=") {
                    if !rest.trim().is_empty() {
                        top.push(rest.trim().to_string());
                    }
                    continue;
                }
                let mut it = line.split('|');
                let key = match it.next() {
                    Some(k) if !k.is_empty() => k,
                    _ => continue,
                };
                let mut m = Meta::default();
                for kv in it {
                    let mut p = kv.splitn(2, '=');
                    let (k, v) = match (p.next(), p.next()) {
                        (Some(k), Some(v)) => (k, v),
                        _ => continue,
                    };
                    match k {
                        "added" => m.added = v.parse().unwrap_or(0),
                        "last" => m.last = v.parse().unwrap_or(0),
                        "order" => m.order = v.parse().unwrap_or(0),
                        _ => {}
                    }
                }
                meta.insert(key.to_string(), m);
            }
        }

        let mut entries: Vec<Entry> = Vec::new();
        let mut fresh = 0usize;
        let dir = books_dir();
        let mut files: Vec<(PathBuf, Option<String>)> = Vec::new();
        collect_epubs(&dir, &dir, 0, &mut files);
        // 外部引用：只登记路径，不拷贝。源文件被用户删掉 / 挪走后这条记录就失效，
        // 顺手从清单里清掉，免得书架里挂着一堆打不开的条目。
        let mut refs = read_refs();
        let before = refs.len();
        refs.retain(|(_, p)| p.is_file() && is_epub(p));
        if refs.len() != before {
            write_refs(&refs);
        }
        for (folder, p) in refs {
            if !p.starts_with(&dir) && !files.iter().any(|(q, _)| q == &p) {
                files.push((p, folder));
            }
        }
        for (p, folder) in files {
            if let Ok(b) = Book::open(&p) {
                let key = file_key(&p);
                let m = match meta.get(&key) {
                    Some(m) => m.clone(),
                    None => {
                        fresh += 1;
                        Meta {
                            added: now_secs(),
                            last: 0,
                            order: 10_000 + fresh,
                        }
                    }
                };
                entries.push(Entry {
                    path: p,
                    title: b.title.clone(),
                    creator: b.creator.clone(),
                    id: b.id.clone(),
                    chapters: b.chapters.len(),
                    added: m.added,
                    last: m.last,
                    order: m.order,
                    folder,
                });
            }
        }
        // 文件夹清单：过滤已不在书架的路径 / 重复收纳，空文件夹丢弃；有变化就写回。
        let mut folders = read_folders();
        let sig = |v: &[Folder]| (v.len(), v.iter().map(|f| f.paths.len()).sum::<usize>());
        let before_sig = sig(&folders);
        let mut seen: Vec<PathBuf> = Vec::new();
        for f in &mut folders {
            f.paths.retain(|p| {
                let ok = entries.iter().any(|e| &e.path == p) && !seen.iter().any(|q| q == p);
                if ok {
                    seen.push(p.clone());
                }
                ok
            });
        }
        folders.retain(|f| !f.paths.is_empty());
        if sig(&folders) != before_sig {
            write_folders(&folders);
        }
        let mut lib = Library {
            entries,
            folders,
            sort,
            custom,
            top,
            meta,
        };
        lib.sort_entries();
        lib.reconcile_top();
        // 旧数据里可能残留只有一本/空文件夹：启动扫描时也按新规则自动解散。
        let dissolved = lib.dissolve_single_folders(None);
        if !dissolved.is_empty() {
            lib.reconcile_top();
        }
        if lib.sort == SortMode::Recent && !lib.custom {
            lib.rebuild_recent_top();
        }
        lib.save_meta();
        lib
    }

    fn sort_entries_by(v: &mut Vec<Entry>, sort: SortMode) {
        match sort {
            SortMode::Recent => v.sort_by(|a, b| {
                b.last
                    .cmp(&a.last)
                    .then_with(|| b.added.cmp(&a.added))
                    .then_with(|| a.title.cmp(&b.title))
            }),
            SortMode::Title => v.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase())),
            SortMode::Added => v.sort_by(|a, b| b.added.cmp(&a.added)),
            SortMode::Manual => v.sort_by(|a, b| a.order.cmp(&b.order)),
        }
    }

    fn sort_entries(&mut self) {
        if self.sort == SortMode::Manual || self.custom {
            // 手动排序模式 / 当前排序模式上叠加过手动拖拽：按保存的显示顺序排。
            self.entries.sort_by(|a, b| a.order.cmp(&b.order));
        } else {
            Self::sort_entries_by(&mut self.entries, self.sort);
        }
    }

    /// 最近阅读排序下重建顶层顺序：文件夹按「文件夹内最近阅读的书」参与排序，
    /// 与顶层散书混排（最近读的排最前）。有手动顶层顺序叠加时不动。
    pub fn rebuild_recent_top(&mut self) {
        if self.sort != SortMode::Recent || self.custom {
            return;
        }
        // (最近阅读, 添加时间, 标题, 是否书, token)
        let mut rows: Vec<(u64, u64, String, bool, String)> = Vec::new();
        for f in &self.folders {
            let mut last = 0u64;
            let mut added = 0u64;
            for p in &f.paths {
                if let Some(e) = self.entries.iter().find(|e| &e.path == p) {
                    last = last.max(e.last);
                    added = added.max(e.added);
                }
            }
            rows.push((last, added, f.name.to_lowercase(), false, Self::ftok(&f.name)));
        }
        for e in &self.entries {
            if self.folder_of_book(&e.path).is_none() {
                rows.push((e.last, e.added, e.title.to_lowercase(), true, Self::btok(&e.path)));
            }
        }
        rows.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.3.cmp(&b.3))
        });
        self.top = rows.into_iter().map(|r| r.4).collect();
    }

    fn ftok(name: &str) -> String {
        format!("F:{name}")
    }

    fn btok(p: &Path) -> String {
        format!("B:{}", p.to_string_lossy())
    }

    /// 把 `top` 与当前书库对齐：丢掉失效条目（被删 / 进文件夹 / 已改名），
    /// 新出现的文件夹与顶层书按默认顺序（先文件夹后书）补到末尾。
    pub(crate) fn reconcile_top(&mut self) {
        let mut valid: Vec<String> = Vec::new();
        for tok in &self.top {
            if let Some(name) = tok.strip_prefix("F:") {
                if self.folders.iter().any(|f| f.name == name) && !valid.contains(tok) {
                    valid.push(tok.clone());
                }
            } else if let Some(p) = tok.strip_prefix("B:") {
                let pb = PathBuf::from(p);
                if self.folder_of_book(&pb).is_none()
                    && self.entries.iter().any(|e| e.path == pb)
                    && !valid.contains(tok)
                {
                    valid.push(tok.clone());
                }
            }
        }
        for f in &self.folders {
            let t = Self::ftok(&f.name);
            if !valid.contains(&t) {
                valid.push(t);
            }
        }
        for e in &self.entries {
            if self.folder_of_book(&e.path).is_none() {
                let t = Self::btok(&e.path);
                if !valid.contains(&t) {
                    valid.push(t);
                }
            }
        }
        self.top = valid;
    }

    /// 顶层条目 `(是否文件夹, 下标)`：文件夹为 folders 下标，书为 entries 下标。
    /// 顺序完全按 `top`（文件夹与书可混排）。
    pub fn top_items(&self) -> Vec<(bool, usize)> {
        let fmap: HashMap<&str, usize> = self
            .folders
            .iter()
            .enumerate()
            .map(|(i, f)| (f.name.as_str(), i))
            .collect();
        let bmap: HashMap<&Path, usize> = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.path.as_path(), i))
            .collect();
        let mut out = Vec::with_capacity(self.top.len());
        for tok in &self.top {
            if let Some(name) = tok.strip_prefix("F:") {
                if let Some(&fi) = fmap.get(name) {
                    out.push((true, fi));
                }
            } else if let Some(p) = tok.strip_prefix("B:") {
                if let Some(&ei) = bmap.get(Path::new(p)) {
                    out.push((false, ei));
                }
            }
        }
        out
    }

    /// 顶层拖拽换位（文件夹 / 书通用）：把 `drag` 移到 `target` 前/后。
    pub fn reorder_top(&mut self, drag: &str, target: &str, after: bool) -> bool {
        if drag == target {
            return false;
        }
        let Some(from) = self.top.iter().position(|t| t == drag) else { return false };
        if !self.top.iter().any(|t| t == target) {
            return false;
        }
        let moved = self.top.remove(from);
        let Some(mut t) = self.top.iter().position(|t| t == target) else { return false };
        if after {
            t += 1;
        }
        let ins = t.min(self.top.len());
        self.top.insert(ins, moved);
        self.sync_from_top();
        true
    }

    /// 把 `top` 的顺序同步回 `folders` 与顶层书在 `entries` 里的位置，并落盘。
    fn sync_from_top(&mut self) {
        let mut fo: Vec<Folder> = Vec::new();
        for tok in &self.top {
            if let Some(name) = tok.strip_prefix("F:") {
                if let Some(f) = self.folders.iter().find(|f| f.name == name) {
                    fo.push(f.clone());
                }
            }
        }
        for f in &self.folders {
            if !fo.iter().any(|g| g.name == f.name) {
                fo.push(f.clone());
            }
        }
        let folders_changed = fo.len() == self.folders.len()
            && fo.iter().zip(self.folders.iter()).any(|(a, b)| a.name != b.name);
        self.folders = fo;
        let loose_new: Vec<PathBuf> = self
            .top
            .iter()
            .filter_map(|t| t.strip_prefix("B:").map(PathBuf::from))
            .collect();
        let positions: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| self.folder_of_book(&e.path).is_none())
            .map(|(i, _)| i)
            .collect();
        if positions.len() == loose_new.len() {
            let old = self.entries.clone();
            for (pos, path) in positions.into_iter().zip(loose_new) {
                if let Some(e) = old.iter().find(|e| e.path == path) {
                    self.entries[pos] = e.clone();
                }
            }
        }
        self.custom = true;
        self.renumber_meta();
        self.save_meta();
        if folders_changed {
            write_folders(&self.folders);
        }
    }

    /// 文件夹内的书：默认跟随主书架当前排序逻辑（最近阅读 / 书名 / 添加时间 / 手动）；
    /// 若在这个文件夹里手动拖拽过（`f.custom`），则按拖好的 `paths` 顺序显示，
    /// 不改主书架的排序模式。
    pub fn folder_entries_sorted(&self, fname: &str) -> Vec<Entry> {
        let Some(f) = self.folders.iter().find(|f| f.name == fname) else { return Vec::new() };
        let by: HashMap<&Path, usize> = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.path.as_path(), i))
            .collect();
        let mut v: Vec<Entry> = f
            .paths
            .iter()
            .filter_map(|p| by.get(p.as_path()).map(|&i| self.entries[i].clone()))
            .collect();
        if !f.custom {
            Self::sort_entries_by(&mut v, self.sort);
        }
        v
    }

    /// 主书架文件夹格只需要前几本封面和总数：一次哈希定位 + 只克隆前 `limit` 本，
    /// 不再每帧把整个文件夹的 Entry（含字符串）全量克隆排序。
    pub fn folder_preview_sorted(&self, fname: &str, limit: usize) -> (usize, Vec<Entry>) {
        let Some(f) = self.folders.iter().find(|f| f.name == fname) else { return (0, Vec::new()) };
        let by: HashMap<&Path, usize> = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.path.as_path(), i))
            .collect();
        let mut refs: Vec<&Entry> = f
            .paths
            .iter()
            .filter_map(|p| by.get(p.as_path()).map(|&i| &self.entries[i]))
            .collect();
        if !f.custom {
            Self::sort_entry_refs(&mut refs, self.sort);
        }
        let n = refs.len();
        (n, refs.into_iter().take(limit).cloned().collect())
    }

    fn sort_entry_refs(v: &mut Vec<&Entry>, sort: SortMode) {
        match sort {
            SortMode::Recent => v.sort_by(|a, b| {
                b.last
                    .cmp(&a.last)
                    .then_with(|| b.added.cmp(&a.added))
                    .then_with(|| a.title.cmp(&b.title))
            }),
            SortMode::Title => v.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase())),
            SortMode::Added => v.sort_by(|a, b| b.added.cmp(&a.added)),
            SortMode::Manual => v.sort_by(|a, b| a.order.cmp(&b.order)),
        }
    }

    /// 文件夹改名：去空格、限 10 字、不允许与其它文件夹重名。成功返回新名字。
    pub fn rename_folder(&mut self, old: &str, new: &str) -> Option<String> {
        let clean: String = new.trim().chars().take(10).collect();
        if clean.is_empty() || clean == old {
            return None;
        }
        if self.folders.iter().any(|f| f.name == clean) {
            return None;
        }
        let f = self.folders.iter_mut().find(|f| f.name == old)?;
        f.name = clean.clone();
        let old_tok = Self::ftok(old);
        let new_tok = Self::ftok(&clean);
        for t in &mut self.top {
            if *t == old_tok {
                *t = new_tok.clone();
            }
        }
        write_folders(&self.folders);
        self.save_meta();
        Some(clean)
    }

    /// 文件夹内部拖拽换位：按当前显示顺序把 `drag` 移到 `target` 的前/后（`after` 为 true 放后面）。
    /// 只给这个文件夹打上手动顺序标记，不改变主书架的排序模式。
    pub fn reorder_in_folder(&mut self, fname: &str, drag: &Path, target: &Path, after: bool) -> bool {
        if drag == target {
            return false;
        }
        let mut order: Vec<PathBuf> = self.folder_entries_sorted(fname).iter().map(|e| e.path.clone()).collect();
        let Some(from) = order.iter().position(|p| p == drag) else { return false };
        if !order.iter().any(|p| p == target) {
            return false;
        }
        let moved = order.remove(from);
        let Some(t) = order.iter().position(|p| p == target) else { return false };
        let ins = (if after { t + 1 } else { t }).min(order.len());
        order.insert(ins, moved);
        let Some(f) = self.folders.iter_mut().find(|f| f.name == fname) else { return false };
        f.paths = order;
        f.custom = true;
        write_folders(&self.folders);
        true
    }

    /// 主书架顶层两本书拖拽换位：按显示顺序把 `drag` 移到 `target` 前/后。
    pub fn reorder_loose_to(&mut self, drag: &Path, target: &Path, after: bool) -> bool {
        self.reorder_top(&Self::btok(drag), &Self::btok(target), after)
    }

    /// 切换排序模式：清掉当前模式上叠加的手动顺序（主书架与各文件夹都回到新模式排序）。
    pub fn set_sort(&mut self, s: SortMode) {
        self.sort = s;
        self.custom = false;
        for f in &mut self.folders {
            f.custom = false;
        }
        write_folders(&self.folders);
        self.sort_entries();
        // 切换排序方式：顶层回到默认布局，清掉混排的手动顺序；
        // 最近阅读模式让文件夹（按内部最近阅读）也参与顶层排序。
        self.top.clear();
        self.reconcile_top();
        if s == SortMode::Recent {
            self.rebuild_recent_top();
        }
        self.save_meta();
    }

    /// 解散文件夹：只去掉分组，书仍留在书架（不删任何文件）。成功返回被放回书架的书数。
    pub fn dissolve_folder(&mut self, name: &str) -> Option<usize> {
        let pos = self.folders.iter().position(|f| f.name == name)?;
        let f = self.folders.remove(pos);
        write_folders(&self.folders);
        self.top.retain(|t| t != &Self::ftok(name));
        self.reconcile_top();
        self.save_meta();
        Some(f.paths.len())
    }

    /// 导入一本书。`folder` 为目标文件夹名：Some 时直接放进该文件夹，None 时插到顶层最前。
    /// 关键是保留当前内存里的顶层顺序，只在原有基础上插新书：不能整库 `scan()` 后
    /// 用 `rebuild_recent_top()` 的结果覆盖 `top`，否则原有书架顺序会被重排。
    pub fn add(&mut self, src: &Path, folder: Option<&str>) -> Option<PathBuf> {
        let dst = import_file(src, None)?;
        let old_top = self.top.clone();
        let mut fresh = Library::scan();
        // 保留原有顶层顺序；scan 只用来补齐 entries / folders / meta。
        fresh.top = old_top;
        let now = now_secs();
        if let Some(m) = fresh.meta.get_mut(&file_key(&dst)) {
            m.last = now;
        }
        if let Some(e) = fresh.entries.iter_mut().find(|e| e.path == dst) {
            e.last = now;
        }
        // 目标文件夹归属由 folders.txt 的 paths 决定；新书插到文件夹内最前。
        let mut in_folder = false;
        if let Some(fname) = folder {
            if let Some(f) = fresh.folders.iter_mut().find(|f| f.name == fname) {
                f.paths.retain(|p| p != &dst);
                f.paths.insert(0, dst.clone());
                // 固定该文件夹的显示顺序，保证新导入的书确实排在最前（不被按标题/添加时间重排）。
                f.custom = true;
                in_folder = true;
                write_folders(&fresh.folders);
            }
        }
        fresh.reconcile_top();
        if !in_folder {
            let tok = Self::btok(&dst);
            fresh.top.retain(|t| t != &tok);
            fresh.top.insert(0, tok);
        }
        fresh.save_meta();
        *self = fresh;
        Some(dst)
    }

    /// 按路径查条目（书架详情用）。
    #[allow(dead_code)]
    pub fn entry_of(&self, path: &Path) -> Option<&Entry> {
        self.entries.iter().find(|e| e.path == path)
    }

    pub fn touch_open(&mut self, path: &Path) {
        self.touch_open_mem(path);
        self.save_meta();
    }

    /// 只更新内存里的最近阅读时间与排序，不立刻写 library.txt（写盘由调用方延迟到退出/挂起）。
    pub fn touch_open_mem(&mut self, path: &Path) {
        let key = file_key(path);
        let t = now_secs();
        let added;
        {
            let m = self.meta.entry(key).or_default();
            m.last = t;
            if m.added == 0 {
                m.added = t;
            }
            added = m.added;
        }
        // `entries` 里的 last/added 是扫描时的快照：读完后同步更新，排序才能立刻生效。
        for e in &mut self.entries {
            if e.path == path {
                e.last = t;
                e.added = added;
            }
        }
        if self.sort == SortMode::Recent {
            // 最近阅读模式下叠加的手动顺序让位于最新阅读：主书架与文件夹内都重新按最近阅读排，
            // 含这本书的文件夹也按内部最新阅读时间参与顶层重排。
            self.custom = false;
            let mut folders_changed = false;
            for f in &mut self.folders {
                if f.custom {
                    f.custom = false;
                    folders_changed = true;
                }
            }
            // 没有文件夹带手动顺序时不再每次开书都同步重写 folders.txt（冷启动磁盘 I/O 更少）。
            if folders_changed {
                write_folders(&self.folders);
            }
            self.sort_entries();
            self.rebuild_recent_top();
        }
    }

    pub fn reorder(&mut self, from: usize, to: usize) {
        if from == to || from >= self.entries.len() || to >= self.entries.len() {
            return;
        }
        let e = self.entries.remove(from);
        self.entries.insert(to, e);
        self.custom = true;
        self.renumber_meta();
        self.reconcile_top_books_only();
        self.save_meta();
    }

    /// 重新按当前 entries 的顶层书顺序刷新 `top` 里的书 token（保持文件夹与书的位置不变）。
    fn reconcile_top_books_only(&mut self) {
        let loose: Vec<String> = self
            .entries
            .iter()
            .filter(|e| self.folder_of_book(&e.path).is_none())
            .map(|e| Self::btok(&e.path))
            .collect();
        let mut slots: Vec<usize> = Vec::new();
        for (i, t) in self.top.iter().enumerate() {
            if t.starts_with("B:") {
                slots.push(i);
            }
        }
        if slots.len() == loose.len() {
            for (slot, tok) in slots.into_iter().zip(loose.into_iter()) {
                self.top[slot] = tok;
            }
        } else {
            self.reconcile_top();
        }
    }

    fn renumber_meta(&mut self) {
        for (i, e) in self.entries.iter().enumerate() {
            let key = file_key(&e.path);
            let m = self.meta.entry(key).or_default();
            m.order = i;
        }
    }

    /// 书是否已被某个文件夹收纳（收纳后不在书架顶层单独占格）。
    pub fn folder_of_book(&self, path: &Path) -> Option<usize> {
        self.folders.iter().position(|f| f.paths.iter().any(|p| p == path))
    }

    /// 自动解散空文件夹与只剩 1 本书的文件夹：剩 1 本时自动解除分组，
    /// 那本书回到主书架并**占据该文件夹原来的顶层槽位**（不是插到最前）。
    /// `keep` 指定的文件夹不参与（如刚把书移入的目标文件夹）。返回被解散的文件夹名。
    fn dissolve_single_folders(&mut self, keep: Option<&str>) -> Vec<String> {
        let mut gone: Vec<String> = Vec::new();
        let mut changed = false;
        let mut i = 0usize;
        while i < self.folders.len() {
            if self.folders[i].paths.len() > 1 || keep.is_some_and(|k| k == self.folders[i].name) {
                i += 1;
                continue;
            }
            let f = self.folders.remove(i);
            changed = true;
            gone.push(f.name.clone());
            let ftok = Self::ftok(&f.name);
            if let Some(p) = f.paths.first() {
                let btok = Self::btok(p);
                let fpos = self.top.iter().position(|t| *t == ftok);
                self.top.retain(|t| *t != ftok && *t != btok);
                let pos = match fpos {
                    Some(p) => self.top[..p.min(self.top.len())]
                        .iter()
                        .filter(|t| **t != ftok && **t != btok)
                        .count(),
                    None => self.top.len(),
                };
                self.top.insert(pos.min(self.top.len()), btok);
            } else {
                self.top.retain(|t| *t != ftok);
            }
        }
        if changed {
            write_folders(&self.folders);
        }
        gone
    }

    /// 把两本书合并成一个新文件夹（拖着一本书落到另一本书上）：新文件夹收纳 [target, drag]。
    /// 返回新文件夹名；失败返回 None。
    pub fn merge_into_new_folder(&mut self, drag: &Path, target: &Path) -> Option<String> {
        if drag == target {
            return None;
        }
        if !self.entries.iter().any(|e| e.path == drag) || !self.entries.iter().any(|e| e.path == target) {
            return None;
        }
        for f in &mut self.folders {
            f.paths.retain(|p| p != drag && p != target);
        }
        self.folders.retain(|f| !f.paths.is_empty());
        self.dissolve_single_folders(None);
        let mut n = 1usize;
        let name = loop {
            let s = format!("文件夹{n}");
            if !self.folders.iter().any(|f| f.name == s) {
                break s;
            }
            n += 1;
        };
        self.folders.push(Folder {
            name: name.clone(),
            paths: vec![target.to_path_buf(), drag.to_path_buf()],
            custom: false,
        });
        // 新文件夹占在「目标书」原来的位置，拖起的那本位置消失。
        let dtok = Self::btok(drag);
        let ttok = Self::btok(target);
        let ftok = Self::ftok(&name);
        let mut new_top: Vec<String> = Vec::new();
        let mut placed = false;
        for t in &self.top {
            if *t == dtok {
                continue;
            }
            if *t == ttok {
                new_top.push(ftok.clone());
                placed = true;
                continue;
            }
            new_top.push(t.clone());
        }
        if !placed {
            new_top.push(ftok);
        }
        self.top = new_top;
        self.reconcile_top();
        self.renumber_meta();
        self.save_meta();
        write_folders(&self.folders);
        Some(name)
    }

    /// 把一本书放进已有文件夹（拖到文件夹格上）。
    pub fn add_to_folder(&mut self, fi: usize, path: &Path) -> bool {
        let Some(target_name) = self.folders.get(fi).map(|f| f.name.clone()) else {
            return false;
        };
        if !self.entries.iter().any(|e| e.path == path) {
            return false;
        }
        // 按名字重新定位目标：移出旧文件夹时源文件夹可能被自动解散，下标会变。
        for f in &mut self.folders {
            f.paths.retain(|p| p != path);
        }
        let Some(tf) = self.folders.iter_mut().find(|f| f.name == target_name) else {
            return false;
        };
        if !tf.paths.iter().any(|p| p == path) {
            tf.paths.push(path.to_path_buf());
        }
        let tok = Self::btok(path);
        self.top.retain(|t| t != &tok);
        // 源文件夹若只剩 1 本，自动解散并把剩余那本放回它的原槽位；目标文件夹保持。
        self.dissolve_single_folders(Some(&target_name));
        self.reconcile_top();
        self.save_meta();
        write_folders(&self.folders);
        true
    }

    /// 把一本书从指定文件夹里移出、放回主书架顶层（文件夹变空或只剩 1 本时自动解散）。
    pub fn remove_from_folder(&mut self, name: &str, path: &Path) -> bool {
        let Some(fi) = self.folders.iter().position(|f| f.name == name) else {
            return false;
        };
        let before = self.folders[fi].paths.len();
        self.folders[fi].paths.retain(|p| p != path);
        if self.folders[fi].paths.len() == before {
            return false;
        }
        // 先让源文件夹自动解散（空则移除；剩 1 本则剩余那本顶替文件夹原槽位）。
        self.dissolve_single_folders(None);
        // 放回顶层：被移出的书放在最前（移出文件夹后占第一格）
        let tok = Self::btok(path);
        if !self.top.contains(&tok) {
            self.top.insert(0, tok);
        }
        self.reconcile_top();
        self.renumber_meta();
        self.save_meta();
        write_folders(&self.folders);
        true
    }

    /// 把给定的一组书归入一个新建文件夹（从其它文件夹里一并移出），自动取「文件夹N」不重名。
    pub fn create_folder_from(&mut self, paths: &[PathBuf]) -> Option<String> {
        let paths: Vec<PathBuf> = paths.iter().filter(|p| self.entries.iter().any(|e| &e.path == *p)).cloned().collect();
        if paths.is_empty() {
            return None;
        }
        for f in &mut self.folders {
            f.paths.retain(|p| !paths.contains(p));
        }
        self.folders.retain(|f| !f.paths.is_empty());
        // 旧文件夹被抽走书后只剩 1 本的自动解散（新文件夹尚未创建，不受影响）。
        self.dissolve_single_folders(None);
        let mut n = 1usize;
        let name = loop {
            let s = format!("文件夹{n}");
            if !self.folders.iter().any(|f| f.name == s) {
                break s;
            }
            n += 1;
        };
        self.folders.push(Folder {
            name: name.clone(),
            paths: paths.clone(),
            custom: true,
        });
        let btoks: Vec<String> = paths.iter().map(|p| Self::btok(p)).collect();
        let first_pos = self.top.iter().position(|t| btoks.contains(t));
        self.top.retain(|t| !btoks.contains(t));
        let ftok = Self::ftok(&name);
        let pos = first_pos.unwrap_or(self.top.len()).min(self.top.len());
        self.top.insert(pos, ftok);
        self.reconcile_top();
        self.renumber_meta();
        self.save_meta();
        write_folders(&self.folders);
        Some(name)
    }

    /// 调整文件夹之间的先后顺序。
    pub fn reorder_folder(&mut self, from: usize, to: usize) {
        if from == to || from >= self.folders.len() || to >= self.folders.len() {
            return;
        }
        let f = self.folders.remove(from);
        self.folders.insert(to, f);
        // 同步 top 里的文件夹 token 顺序（书的位置不动）。
        let ftoks: Vec<String> = self.top.iter().filter(|t| t.starts_with("F:")).cloned().collect();
        if ftoks.len() == self.folders.len() {
            let mut it = ftoks.into_iter();
            for t in &mut self.top {
                if t.starts_with("F:") {
                    if let Some(n) = it.next() {
                        *t = n;
                    }
                }
            }
        }
        write_folders(&self.folders);
        self.save_meta();
    }

    /// 调整书架顶层两本（未收纳的）书的先后顺序（`from`/`to` 为 `entries` 下标）。
    pub fn reorder_loose(&mut self, from: usize, to: usize) {
        if from == to || from >= self.entries.len() || to >= self.entries.len() {
            return;
        }
        let e = self.entries.remove(from);
        self.entries.insert(to, e);
        self.custom = true;
        self.renumber_meta();
        self.save_meta();
    }

    /// 从书架移除一本书：条目、元数据、封面缓存一并清掉。
    ///
    /// `delete_file` 决定要不要连磁盘上的源文件一起删——导入不拷贝之后，
    /// 那个文件就是用户自己的书，删不删必须由用户点头。
    /// 返回值只在「要求删文件但删失败」时是 `Some(原因)`，条目本身一定已经移除。
    pub fn remove(&mut self, path: &Path, delete_file: bool) -> Option<String> {
        let key = file_key(path);
        let before = self.entries.len();
        self.entries.retain(|e| e.path != path);
        self.meta.remove(&key);
        if self.entries.len() == before {
            return None;
        }
        // 从文件夹里一并移出（空文件夹消失；只剩 1 本的自动解散并把剩余书顶替原槽位）
        let had_folder = self.folder_of_book(path).is_some();
        for f in &mut self.folders {
            f.paths.retain(|p| p != path);
        }
        self.folders.retain(|f| !f.paths.is_empty());
        let dissolved = self.dissolve_single_folders(None);
        if had_folder || !dissolved.is_empty() {
            write_folders(&self.folders);
        }
        let tok = Self::btok(path);
        self.top.retain(|t| t != &tok);
        self.reconcile_top();
        // 外部引用不管删不删文件都要从清单里去掉。
        let mut refs = read_refs();
        let n = refs.len();
        refs.retain(|(_, p)| p != path);
        if refs.len() != n {
            write_refs(&refs);
        }
        let mut err = None;
        if delete_file {
            if let Err(e) = fs::remove_file(path) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    err = Some(format!("删除文件失败：{e}"));
                }
            }
        }
        let _ = fs::remove_file(cover_file(path));
        self.save_meta();
        err
    }

    /// 延迟落盘：把内存中已更新的最近阅读/排序写回 library.txt。
    pub fn flush_meta(&mut self) {
        self.save_meta();
    }

    pub(crate) fn save_meta(&mut self) {
        let mut txt = format!("sort={}\ncustom={}\n", self.sort.key(), if self.custom { 1 } else { 0 });
        for t in &self.top {
            txt.push_str("top=");
            txt.push_str(t);
            txt.push('\n');
        }
        for (i, e) in self.entries.iter().enumerate() {
            let key = file_key(&e.path);
            let m = self.meta.entry(key.clone()).or_default();
            if self.sort == SortMode::Manual || self.custom {
                m.order = i;
            }
            txt.push_str(&format!(
                "{}|added={}|last={}|order={}\n",
                key, m.added, m.last, m.order
            ));
        }
        crate::settings::store_write("library", &txt);
    }
}

fn is_epub(p: &Path) -> bool {
    p.extension()
        .map(|e| e.to_string_lossy().eq_ignore_ascii_case("epub"))
        .unwrap_or(false)
}

fn collect_epubs(dir: &Path, root: &Path, depth: usize, out: &mut Vec<(PathBuf, Option<String>)>) {
    if depth > 3 {
        return;
    }
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return,
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_epubs(&p, root, depth + 1, out);
            continue;
        }
        if !is_epub(&p) {
            continue;
        }
        let folder = p
            .parent()
            .and_then(|par| par.strip_prefix(root).ok())
            .map(|rel| rel.to_string_lossy().replace('\\', "/"))
            .filter(|s| !s.is_empty());
        out.push((p, folder));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::data_dir;
    use std::sync::Mutex;

    // 测试读写 data_dir() 下三个清单文件；测试 exe 在 target/debug/deps，
    // 与真实书架（target/debug）隔离，但同进程多个测试仍需串行并恢复现场。
    static LOCK: Mutex<()> = Mutex::new(());

    struct Restore {
        data: Option<Vec<u8>>,
    }
    impl Restore {
        fn new() -> Self {
            let p = crate::settings::data_dir().join("data.txt");
            let data = fs::read(&p).ok();
            crate::settings::store_clear("library");
            crate::settings::store_clear("refs");
            crate::settings::store_clear("folders");
            Restore { data }
        }
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            let p = crate::settings::data_dir().join("data.txt");
            match &self.data {
                Some(d) => { let _ = fs::write(&p, d); }
                None => { let _ = fs::remove_file(&p); }
            }
        }
    }

    fn fixture() -> Option<PathBuf> {
        let p = PathBuf::from(r"C:\GitHub\sumire-epub-rs\dist\books\混合测试用.epub");
        p.is_file().then_some(p)
    }

    /// 拖入导入：新书插到最前，且保留原有 top 顺序（不被 scan 的 rebuild_recent_top 重排）。
    #[test]
    fn add_puts_new_book_first_keeping_order() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = Restore::new();
        let Some(src) = fixture() else { return };
        let mut lib = Library::default();
        let first = lib.add(&src, None).unwrap();
        let first_tok = Library::btok(&first);
        let src2 = data_dir().join("uitest_add_second.epub");
        fs::copy(&src, &src2).unwrap();
        let second = lib.add(&src2, None).unwrap();
        let second_tok = Library::btok(&second);
        let _ = fs::remove_file(&src2);

        assert_eq!(lib.top.first(), Some(&second_tok), "新书应在最前，top={:?}", lib.top);
        let i1 = lib.top.iter().position(|t| t == &first_tok).unwrap();
        let i2 = lib.top.iter().position(|t| t == &second_tok).unwrap();
        assert!(i2 < i1, "新书应排在原有书之前，top={:?}", lib.top);
    }

    /// 拖入命中文件夹：新书进该文件夹、不占顶层槽位。
    #[test]
    fn add_into_folder_not_top() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = Restore::new();
        let Some(src) = fixture() else { return };
        let mut lib = Library::default();
        let a = lib.add(&src, None).unwrap();
        // 文件夹至少 2 本，否则 scan 会自动解散单本文件夹
        let b_src = data_dir().join("uitest_folder_b.epub");
        fs::copy(&src, &b_src).unwrap();
        let b = lib.add(&b_src, None).unwrap();
        write_folders(&[Folder { name: "测试文件夹".into(), paths: vec![a.clone(), b.clone()], custom: false }]);
        let mut lib = Library::scan();
        let src2 = data_dir().join("uitest_add_folder.epub");
        fs::copy(&src, &src2).unwrap();
        let second = lib.add(&src2, Some("测试文件夹")).unwrap();
        let second_tok = Library::btok(&second);

        let f = lib.folders.iter().find(|f| f.name == "测试文件夹");
        assert!(f.is_some_and(|f| f.paths.first() == Some(&second)), "新书应进入目标文件夹并排最前，folders={:?}", lib.folders);
        assert!(!lib.top.contains(&second_tok), "进文件夹的书不应占顶层槽位，top={:?}", lib.top);
        let _ = fs::remove_file(&b_src);
        let _ = fs::remove_file(&src2);
    }
}