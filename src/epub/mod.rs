//! `Book`：打开 / 元数据 / 章节清单 / 资源读取。

pub mod container;
pub mod opf;
pub mod toc;

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use container::{dir_of, normalize_path, percent_decode, Archive};
pub use toc::TocNode;

#[derive(Clone, Debug)]
pub struct Chapter {
    pub name: String,
    pub title: String,
    pub href: String,
}

pub struct Book {
    pub path: PathBuf,
    pub id: String,
    pub title: String,
    pub creator: String,
    /// OPF 元数据（界面暂未展示，保留供详情/筛选使用）。
    #[allow(dead_code)]
    pub language: String,
    #[allow(dead_code)]
    pub identifier: String,
    pub chapters: Vec<Chapter>,
    pub toc: Vec<TocNode>,
    pub cover: Option<String>,
    archive: Archive,
}

impl Book {
    pub fn open(path: &Path) -> Result<Book, String> {
        let archive = Archive::open(path)?;
        let container_xml = archive
            .read_text("META-INF/container.xml")
            .ok_or_else(|| "缺少 META-INF/container.xml".to_string())?;
        let opf_path = find_rootfile(&container_xml).ok_or_else(|| "container.xml 无 rootfile".to_string())?;
        let opf_xml = archive
            .read_text(&opf_path)
            .ok_or_else(|| format!("读不到 OPF: {opf_path}"))?;
        let dir = dir_of(&opf_path);
        let meta = opf::parse(&opf_xml);

        let mut chapters: Vec<Chapter> = Vec::new();
        for idref in &meta.spine {
            let item = match meta.item_by_id(idref) {
                Some(i) => i,
                None => continue,
            };
            let href = normalize_path(&dir, &item.href);
            chapters.push(Chapter {
                name: href.clone(),
                title: String::new(),
                href: item.href.clone(),
            });
        }

        let toc = load_toc(&archive, &meta, &dir);

        // 章节标题跟随目录：精确匹配取第一条（同一文件多条目录时以最先出现的条目为准，
        // 条目本身无标题时也保留空串——这是目录明确给出的空标题，不能被正文兜底或
        // 前一章标题覆盖，否则 0008.xhtml 这种空白条目章会张冠李戴成上一章标题），
        // 目录里完全没有条目的文件沿用前面最近的目录条目标题。
        let mut entries: Vec<(usize, String)> = Vec::new();
        for (href, title) in flatten_toc(&toc) {
            if let Some(ci) = chapter_index_of(&chapters, &href) {
                entries.push((ci, title));
            }
        }
        let mut pinned = vec![false; chapters.len()];
        for (i, ch) in chapters.iter_mut().enumerate() {
            if let Some((_, t)) = entries.iter().find(|(ci, _)| *ci == i) {
                ch.title = t.clone();
                pinned[i] = true;
            } else {
                let chosen = entries
                    .iter()
                    .filter(|(ci, t)| *ci <= i && !t.is_empty())
                    .max_by_key(|(ci, _)| *ci);
                ch.title = chosen.map(|(_, t)| t.clone()).unwrap_or_default();
            }
        }

        // 封面优先级：OPF 显式指定 → 文件名 cover*；都没有则无封面（显示书名 / 文件名）。
        let cover = meta
            .cover_item()
            .map(|i| normalize_path(&dir, &i.href))
            .filter(|p| archive.read_prefix(p, 16).is_some())
            .or_else(|| fallback_cover(&archive));

        let id = book_id(path);
        // OPF 里没有书名时沿用文件名（去掉扩展名），比「未命名」更容易辨认。
        let title = if meta.title.trim().is_empty() {
            path.file_stem()
                .map(|s| s.to_string_lossy().trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "未命名".to_string())
        } else {
            meta.title.clone()
        };

        // 目录没给标题的章节（目录缺失或 href 与正文对不上）：用正文首个标题兜底，
        // 不再按 spine 顺序臆造「第 N 章」——那样会凭空多出并不存在的章号。
        fill_titles_from_content(&mut chapters, &pinned, &archive, &title);
        Ok(Book {
            path: path.to_path_buf(),
            id,
            title,
            creator: meta.creator.clone(),
            language: meta.language.clone(),
            identifier: meta.identifier.clone(),
            chapters,
            toc,
            cover,
            archive,
        })
    }

    pub fn chapter_source(&self, index: usize) -> Option<String> {
        let ch = self.chapters.get(index)?;
        self.archive.read_text(&ch.name)
    }

    /// 资源在 zip 里的候选条目名（相对写法 + 原写法），供后台线程自行读取。
    /// 与 `read_relative` 的查找顺序一致：先按章节相对路径，再按原写法。
    pub fn resource_names(&self, chapter: usize, src: &str) -> (String, String) {
        let base = self.chapters.get(chapter).map(|c| dir_of(&c.name)).unwrap_or_default();
        (normalize_path(&base, src), src.to_string())
    }

    /// 按章节相对路径读资源（图片 `src` 多为相对写法）。
    pub fn read_relative(&self, chapter: usize, src: &str) -> Option<Vec<u8>> {
        let (full, raw) = self.resource_names(chapter, src);
        self.archive
            .read(&full)
            .or_else(|| self.archive.read(&raw))
    }

    pub fn cover_bytes(&self) -> Option<Vec<u8>> {
        self.archive.read(self.cover.as_deref()?)
    }

    /// 只读资源开头若干字节：探测图片宽高只需要文件头，不必把整张图解压出来。
    pub fn read_prefix_relative(&self, chapter: usize, src: &str, limit: u64) -> Option<Vec<u8>> {
        let base = self.chapters.get(chapter).map(|c| dir_of(&c.name)).unwrap_or_default();
        let full = normalize_path(&base, src);
        self.archive
            .read_prefix(&full, limit)
            .or_else(|| self.archive.read_prefix(src, limit))
    }

    /// 按目录里的 href（可能带锚点/相对路径）定位章节下标。
    pub fn chapter_by_href(&self, href: &str) -> Option<usize> {
        let clean = href.split('#').next().unwrap_or("");
        let clean = percent_decode(clean);
        if clean.is_empty() {
            return None;
        }
        chapter_index_of(&self.chapters, &clean)
    }
}

fn load_toc(archive: &Archive, meta: &opf::Opf, dir: &str) -> Vec<TocNode> {
    load_toc_raw(archive, meta, dir)
}

fn load_toc_raw(archive: &Archive, meta: &opf::Opf, dir: &str) -> Vec<TocNode> {
    if let Some(nav) = meta.nav_item() {
        let path = normalize_path(dir, &nav.href);
        if let Some(xml) = archive.read_text(&path) {
            let nodes = toc::parse_nav(&xml);
            if !nodes.is_empty() {
                return fix_hrefs(nodes, &dir_of(&path));
            }
        }
    }
    let ncx_item = meta
        .toc_id
        .as_deref()
        .and_then(|id| meta.item_by_id(id))
        .map(|i| i.clone())
        .or_else(|| {
            meta.items
                .iter()
                .find(|i| i.media_type == "application/x-dtbncx+xml")
                .cloned()
        });
    if let Some(item) = ncx_item {
        let path = normalize_path(dir, &item.href);
        if let Some(xml) = archive.read_text(&path) {
            return fix_hrefs(toc::parse_ncx(&xml), &dir_of(&path));
        }
    }
    Vec::new()
}

/// 把目录条目里的相对 href 解析成 zip 内规范路径（基准是目录文件自身所在目录），锚点原样保留。
fn fix_hrefs(mut nodes: Vec<TocNode>, dir: &str) -> Vec<TocNode> {
    for n in nodes.iter_mut() {
        if !n.href.is_empty() {
            let (path, anchor) = split_anchor(&n.href);
            let full = normalize_path(dir, &path);
            n.href = if anchor.is_empty() {
                full
            } else {
                format!("{full}#{anchor}")
            };
        }
        n.children = fix_hrefs(std::mem::take(&mut n.children), dir);
    }
    nodes
}

fn split_anchor(href: &str) -> (String, String) {
    match href.find('#') {
        Some(i) => (href[..i].to_string(), href[i + 1..].to_string()),
        None => (href.to_string(), String::new()),
    }
}

fn flatten_toc(nodes: &[TocNode]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    fn walk(nodes: &[TocNode], out: &mut Vec<(String, String)>) {
        for n in nodes {
            if !n.href.is_empty() {
                out.push((n.href.clone(), n.title.clone()));
            }
            walk(&n.children, out);
        }
    }
    walk(nodes, &mut out);
    out
}

/// 用正文首个标题（h1~h3，其次 <title>）补上没有目录标题的章节名。
/// 同一份正文里多个 spine 文件共用一章时（文件里没有标题），沿用上一个标题。
/// `<title>` 恰好是书名时不算章节名（生成式 EPUB 常把书名写进每个文件）。
fn fill_titles_from_content(
    chapters: &mut [Chapter],
    pinned: &[bool],
    archive: &Archive,
    book_title: &str,
) {
    let mut prev = String::new();
    for (i, ch) in chapters.iter_mut().enumerate() {
        // 目录精确给出的章节标题（含空标题）不再被正文标题 / 前一章兜底覆盖。
        if pinned.get(i).copied().unwrap_or(false) {
            if !ch.title.trim().is_empty() {
                prev = ch.title.clone();
            }
            continue;
        }
        if !ch.title.trim().is_empty() {
            prev = ch.title.clone();
            continue;
        }
        let found = archive
            .read_head(&ch.name, 8192)
            .as_deref()
            .and_then(heading_title)
            .unwrap_or_default();
        // 自动生成 EPUB 常把 xhtml 文件名（含或不含扩展名）写进 <title>，如 c9 / c9.xhtml；
        // 这不是章节标题，直接留空，也不拿上一章标题顶替（表纸页缺失时同样留空）。
        let file_name = basename(&ch.name);
        let file_stem = file_name.rsplit_once('.').map(|(s, _)| s).unwrap_or(&file_name);
        let from_file = found.eq_ignore_ascii_case(file_stem) || found.eq_ignore_ascii_case(&file_name);
        let found = if found.eq_ignore_ascii_case(book_title.trim()) || from_file {
            String::new()
        } else {
            found
        };
        ch.title = if from_file {
            String::new()
        } else if found.is_empty() {
            prev.clone()
        } else {
            found
        };
        prev = ch.title.clone();
    }
}

fn heading_title(html: &str) -> Option<String> {
    for tag in ["h1", "h2", "h3"] {
        let open = format!("<{tag}");
        let lower = html.to_ascii_lowercase();
        let mut from = 0;
        while let Some(i) = lower[from..].find(&open) {
            let at = from + i;
            let end = at + open.len();
            // `<h1>` 或 `<h1 class=...>`：必须紧跟 '>' 或空白，避免命中 <h10> 之类。
            match lower.as_bytes().get(end) {
                Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') => {}
                _ => {
                    from = end;
                    continue;
                }
            }
            let inner_start = lower[at..].find('>').map(|k| at + k + 1)?;
            let close = format!("</{tag}");
            let inner_end = lower[inner_start..]
                .find(&close)
                .map(|k| inner_start + k)
                .unwrap_or_else(|| floor_boundary(html, html.len().min(inner_start + 400)));
            let text = plain_text(&html[inner_start..inner_end]);
            if !text.is_empty() {
                return Some(text);
            }
            from = inner_end;
        }
    }
    let lower = html.to_ascii_lowercase();
    let i = lower.find("<title")?;
    let start = lower[i..].find('>').map(|k| i + k + 1)?;
    let end = lower[start..].find("</title").map(|k| start + k)?;
    let text = plain_text(&html[start..end]);
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// 取不超过 `i` 的最大字符边界（避免按字节截断时切在多字节字符中间）。
fn floor_boundary(s: &str, mut i: usize) -> usize {
    if i >= s.len() {
        return s.len();
    }
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// 去掉标签、折叠空白、截断到 40 字，作为章节名。
fn plain_text(src: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in src.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    let flat: String = decoded.split_whitespace().collect::<Vec<_>>().join(" ");
    let flat: String = flat.chars().take(40).collect();
    flat.trim().to_string()
}

fn chapter_index_of(chapters: &[Chapter], href: &str) -> Option<usize> {
    let href = href.split('#').next().unwrap_or("");
    let normalized = normalize_path("", href);
    let want = basename(&normalized);
    let mut loose = None;
    for (i, ch) in chapters.iter().enumerate() {
        if ch.name == normalized || ch.href == href {
            return Some(i);
        }
        if loose.is_none() && basename(&ch.name) == want {
            loose = Some(i);
        }
    }
    loose
}

fn basename(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase()
}

/// 图片扩展名（封面候选只看这些，排除 xhtml/css/js 等）。
fn is_image_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.rsplit('.').next(),
        Some("jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "svg")
    )
}

/// 自然排序的段：数字段按数值、文本段按小写字典序。
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum NatSeg {
    Text(String),
    Num(u64),
}

/// 自然排序（数字段按数值、字母不分大小写）：`img2.jpg` < `img10.jpg`。
fn natural_key(s: &str) -> Vec<NatSeg> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i].is_ascii_digit() {
            let start = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            let num = s[start..i].parse::<u64>().unwrap_or(u64::MAX);
            out.push(NatSeg::Num(num));
        } else {
            let start = i;
            while i < b.len() && !b[i].is_ascii_digit() {
                i += 1;
            }
            out.push(NatSeg::Text(s[start..i].to_ascii_lowercase()));
        }
    }
    out
}

/// OPF 未指定封面时的唯一回退：文件名（basename）以 `cover` 开头的图片，自然排序取第一个。
/// 没有 cover* 命名就返回 None，让书架显示书名 / 文件名，不再拿自然序第一张图片乱顶封面。
fn fallback_cover(archive: &Archive) -> Option<String> {
    let mut imgs: Vec<&String> = archive
        .names()
        .iter()
        .filter(|n| {
            !n.ends_with('/') && is_image_name(n) && basename(n).starts_with("cover")
        })
        .collect();
    if imgs.is_empty() {
        return None;
    }
    imgs.sort_by(|a, b| natural_key(a).cmp(&natural_key(b)));
    archive.find(imgs[0])
}

fn find_rootfile(xml: &str) -> Option<String> {
    let key = "full-path=";
    let idx = xml.find(key)?;
    let rest = &xml[idx + key.len()..];
    let quote = rest.chars().next()?;
    let q = if quote == '"' || quote == '\'' { quote } else { return None };
    let rest = &rest[1..];
    let end = rest.find(q)?;
    Some(rest[..end].to_string())
}

fn book_id(path: &Path) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.to_string_lossy().hash(&mut h);
    if let Ok(md) = std::fs::metadata(path) {
        md.len().hash(&mut h);
        if let Ok(t) = md.modified() {
            if let Ok(d) = t.duration_since(std::time::UNIX_EPOCH) {
                d.as_secs().hash(&mut h);
            }
        }
    }
    format!("{:016x}", h.finish())
}