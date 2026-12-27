//! zip 容器封装：中央目录只解析一次，之后按名随机读。

use std::cell::RefCell;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use zip::ZipArchive;

pub struct Archive {
    inner: RefCell<ZipArchive<File>>,
    names: Vec<String>,
}

impl Archive {
    pub fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("open: {e}"))?;
        let zip = ZipArchive::new(file).map_err(|e| format!("zip: {e}"))?;
        let mut names = Vec::with_capacity(zip.len());
        for i in 0..zip.len() {
            if let Some(Ok(n)) = zip.name_for_index(i) {
                names.push(n.to_string());
            }
        }
        Ok(Archive {
            inner: RefCell::new(zip),
            names,
        })
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn find(&self, name: &str) -> Option<String> {
        if self.names.iter().any(|n| n == name) {
            return Some(name.to_string());
        }
        let lower = name.to_lowercase();
        self.names
            .iter()
            .find(|n| n.to_lowercase() == lower)
            .cloned()
    }

    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        let real = self.find(name)?;
        let mut zip = self.inner.borrow_mut();
        let mut f = zip.by_name(&real).ok()?;
        let mut buf = Vec::with_capacity(f.size() as usize);
        f.read_to_end(&mut buf).ok()?;
        Some(buf)
    }

    /// 只读条目开头若干字节（原样字节，不做 UTF-8 解码）。
    /// 探测图片宽高只需要文件头，整条读出来在大图上要解压几十 MB。
    pub fn read_prefix(&self, name: &str, limit: u64) -> Option<Vec<u8>> {
        let real = self.find(name)?;
        let mut zip = self.inner.borrow_mut();
        let f = zip.by_name(&real).ok()?;
        let mut buf = Vec::new();
        f.take(limit).read_to_end(&mut buf).ok()?;
        Some(buf)
    }

    pub fn read_text(&self, name: &str) -> Option<String> {
        let buf = self.read(name)?;
        Some(decode_utf8(&buf))
    }

    /// 只读文件开头若干字节（用于取章节标题这类只需要开头内容的场景）。
    pub fn read_head(&self, name: &str, limit: u64) -> Option<String> {
        let real = self.find(name)?;
        let mut zip = self.inner.borrow_mut();
        let f = zip.by_name(&real).ok()?;
        let mut buf = Vec::new();
        f.take(limit).read_to_end(&mut buf).ok()?;
        Some(decode_utf8(&buf))
    }
}

fn decode_utf8(buf: &[u8]) -> String {
    match String::from_utf8(buf.to_vec()) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    }
}

/// 资源名归一化：去掉开头的 `/` 与 `./`，折叠 `a/../b`。
pub fn normalize_path(base: &str, href: &str) -> String {
    let href = percent_decode(href);
    let joined = if href.starts_with('/') {
        href.trim_start_matches('/').to_string()
    } else if base.is_empty() {
        href
    } else {
        format!("{base}/{href}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in joined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

pub fn dir_of(path: &str) -> String {
    match path.rfind('/') {
        Some(i) => path[..i].to_string(),
        None => String::new(),
    }
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = hex_val(bytes[i + 1]);
            let lo = hex_val(bytes[i + 2]);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}