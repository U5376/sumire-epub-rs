//! 书架：扫描书库目录、导入拖入的 EPUB、记录排序与打开时间。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::epub::Book;
use crate::settings::{books_dir, data_dir};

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

#[derive(Clone, Debug, Default)]
struct Meta {
    added: u64,
    last: u64,
    order: usize,
}

#[derive(Clone)]
pub struct Library {
    pub entries: Vec<Entry>,
    pub sort: SortMode,
    meta: HashMap<String, Meta>,
}

impl Default for Library {
    fn default() -> Self {
        Library {
            entries: Vec::new(),
            sort: SortMode::Recent,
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

fn library_path() -> PathBuf {
    data_dir().join("library.txt")
}

fn file_key(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// 自定义封面文件位置：放在数据目录的 covers 下，按书名文件命名。
pub fn cover_file(p: &Path) -> PathBuf {
    crate::settings::covers_dir().join(file_key(p))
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

/// 导入一本书：拷进书库（`group` 非空时放进同名分组子目录），顺带生成封面缩略图。
/// 返回书库内的目标路径；文件本身不是 EPUB 或拷贝失败时返回 None。
pub fn import_file(src: &Path, group: Option<&str>) -> Option<PathBuf> {
    if !is_epub(src) {
        return None;
    }
    let name = src.file_name()?.to_os_string();
    let group = group.map(str::trim).filter(|g| !g.is_empty());
    let dst = match group {
        Some(g) => {
            let dir = books_dir().join(safe_dir_name(g));
            fs::create_dir_all(&dir).ok()?;
            dir.join(name)
        }
        None => books_dir().join(name),
    };
    if dst != src && fs::copy(src, &dst).is_err() {
        return None;
    }
    ensure_cover(&dst);
    Some(dst)
}

/// 分组目录名清洗：去掉路径分隔符与 Windows 保留字符，避免拼出非法路径。
fn safe_dir_name(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
            out.push('_');
        } else {
            out.push(c);
        }
    }
    let t = out.trim_matches(['.', ' ']).to_string();
    if t.is_empty() {
        "导入".to_string()
    } else {
        t
    }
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
    fs::write(&dst, &webp).is_ok()
}

impl Library {
    pub fn scan() -> Library {
        let mut meta: HashMap<String, Meta> = HashMap::new();
        let mut sort = SortMode::Recent;
        if let Ok(txt) = fs::read_to_string(library_path()) {
            for line in txt.lines() {
                if let Some(rest) = line.strip_prefix("sort=") {
                    sort = SortMode::parse(rest.trim());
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
        let mut lib = Library {
            entries,
            sort,
            meta,
        };
        lib.sort_entries();
        lib.save_meta();
        lib
    }

    fn sort_entries(&mut self) {
        match self.sort {
            SortMode::Recent => self.entries.sort_by(|a, b| {
                b.last
                    .cmp(&a.last)
                    .then_with(|| b.added.cmp(&a.added))
                    .then_with(|| a.title.cmp(&b.title))
            }),
            SortMode::Title => self
                .entries
                .sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase())),
            SortMode::Added => self.entries.sort_by(|a, b| b.added.cmp(&a.added)),
            SortMode::Manual => self.entries.sort_by(|a, b| a.order.cmp(&b.order)),
        }
    }

    pub fn set_sort(&mut self, s: SortMode) {
        self.sort = s;
        self.sort_entries();
        self.save_meta();
    }

    pub fn add(&mut self, src: &Path) -> Option<PathBuf> {
        let dst = import_file(src, None)?;
        let fresh = Library::scan();
        self.entries = fresh.entries;
        self.meta = fresh.meta;
        self.sort_entries();
        self.save_meta();
        Some(dst)
    }

    /// 按路径查条目（书架详情用）。
    #[allow(dead_code)]
    pub fn entry_of(&self, path: &Path) -> Option<&Entry> {
        self.entries.iter().find(|e| e.path == path)
    }

    pub fn touch_open(&mut self, path: &Path) {
        let key = file_key(path);
        let t = now_secs();
        let m = self.meta.entry(key).or_default();
        m.last = t;
        if m.added == 0 {
            m.added = t;
        }
        self.save_meta();
    }

    pub fn reorder(&mut self, from: usize, to: usize) {
        if from == to || from >= self.entries.len() || to >= self.entries.len() {
            return;
        }
        let e = self.entries.remove(from);
        self.entries.insert(to, e);
        for (i, e) in self.entries.iter().enumerate() {
            let key = file_key(&e.path);
            let m = self.meta.entry(key).or_default();
            m.order = i;
        }
        self.sort = SortMode::Manual;
        self.save_meta();
    }

    /// 从书架删除一本书：条目与元数据一并移除，书库目录里的文件也删掉。
    pub fn remove(&mut self, path: &Path) -> bool {
        let key = file_key(path);
        let before = self.entries.len();
        self.entries.retain(|e| e.path != path);
        self.meta.remove(&key);
        if self.entries.len() == before {
            return false;
        }
        // 只删书库目录内的文件：外部路径只从书架移除，不动用户的原始文件。
        if path.starts_with(books_dir()) {
            let _ = fs::remove_file(path);
        }
        let _ = fs::remove_file(cover_file(path));
        self.save_meta();
        true
    }

    fn save_meta(&mut self) {
        let mut txt = format!("sort={}\n", self.sort.key());
        for (i, e) in self.entries.iter().enumerate() {
            let key = file_key(&e.path);
            let m = self.meta.entry(key.clone()).or_default();
            if self.sort == SortMode::Manual {
                m.order = i;
            }
            txt.push_str(&format!(
                "{}|added={}|last={}|order={}\n",
                key, m.added, m.last, m.order
            ));
        }
        let _ = fs::write(library_path(), txt);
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