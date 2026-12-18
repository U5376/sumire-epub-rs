//! 设置与进度持久化（纯文本键值，避免引入 serde）。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const FONT_SIZE_MIN: f32 = 8.0;
pub const FONT_SIZE_MAX: f32 = 24.0;
pub const SPACING_MIN: f32 = 1.0;
pub const SPACING_MAX: f32 = 3.0;
pub const ZONE_MIN: f32 = 0.05;
pub const ZONE_MAX: f32 = 0.35;
pub const UI_SCALE_MIN: f32 = 0.75;
pub const UI_SCALE_MAX: f32 = 1.60;

#[derive(Clone, Debug)]
pub struct Settings {
    pub size: f32,
    pub spacing: f32,
    pub img_ratio: f32,
    /// 日间主题下标（`theme::DAY` 的顺序，与夜间主题互不影响）；
    /// 取 `theme::DAY.len()` 表示使用自定义配色。
    pub theme: u8,
    /// 夜间主题下标（`theme::NIGHT` 的顺序）。
    pub night: u8,
    /// 是否处于夜间模式：按钮在日间 / 夜间主题之间切换。
    pub night_mode: bool,
    /// 日间「自定义」主题的底色与字色（RGB）。
    pub custom_bg: [u8; 3],
    pub custom_fg: [u8; 3],
    pub font: String,
    pub toc_w: f32,
    pub toc_collapsed: HashSet<String>,
    pub top: bool,
    pub swipe_back: bool,
    /// 左右翻页热区占画布宽度的比例。
    pub zone: f32,
    /// 界面整体缩放（目录、工具栏等小字体放大用）。
    pub ui_scale: f32,
    /// 划线下划线颜色（RGB）。
    pub hl_color: [u8; 3],
    /// 划线样式：0 直线 / 1 波浪 / 2 点线。
    pub hl_style: u8,
    /// 阅读亮度（1.0 为原始亮度，越小画面越暗）。
    pub bright: f32,
    /// 翻页动画：0 滑动 / 1 仿真 / 2 无动作（即时切换）。
    pub anim: u8,
    /// 窗口位置与大小（逻辑像素 x,y,w,h）。
    pub win: Option<[i32; 4]>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            size: 12.0,
            spacing: 1.0,
            img_ratio: 0.8,
            theme: 0,
            night: 0,
            night_mode: false,
            custom_bg: [0xF5, 0xF4, 0xF0],
            custom_fg: [0x3D, 0x3D, 0x3D],
            font: String::new(),
            toc_w: 260.0,
            toc_collapsed: HashSet::new(),
            top: false,
            swipe_back: true,
            zone: 0.10,
            ui_scale: 1.0,
            hl_color: [0x2B, 0x6C, 0xB0],
            hl_style: 0,
            bright: 1.0,
            anim: 0,
            win: None,
        }
    }
}

impl Settings {
    /// 当前生效的主题：夜间模式下走独立的夜间主题表。
    pub fn theme(&self) -> crate::render::theme::Theme {
        if self.night_mode {
            crate::render::theme::night(self.night)
        } else if self.theme as usize >= crate::render::theme::DAY.len() {
            crate::render::theme::custom(self.custom_bg, self.custom_fg)
        } else {
            crate::render::theme::get(self.theme)
        }
    }

    pub fn is_dark(&self) -> bool {
        self.theme().dark
    }

    /// 画布缓存的键：日间/夜间切换、自定义配色也要让画布失效。
    pub fn theme_key(&self) -> u16 {
        if self.night_mode {
            (0x100 | self.night as u16).min(0x1FF)
        } else if self.theme as usize >= crate::render::theme::DAY.len() {
            // 自定义配色：把底色/字色压成 8 位，任一项改动都会换 key。
            let b = self.custom_bg;
            let f = self.custom_fg;
            let mix = ((b[0] as u16 + b[1] as u16 * 3 + b[2] as u16 * 7 + f[0] as u16 * 11
                + f[1] as u16 * 13
                + f[2] as u16 * 17)
                % 128) as u16;
            0x200 | mix
        } else {
            self.theme as u16
        }
    }
}

/// 便携式数据目录：固定放在 exe 所在目录（首次运行从旧的 %APPDATA%\sumire 迁移）。
pub fn data_dir() -> PathBuf {
    static MIGRATE: std::sync::Once = std::sync::Once::new();
    let dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let _ = fs::create_dir_all(&dir);
    let d = dir.clone();
    MIGRATE.call_once(|| migrate_legacy(&d));
    dir
}

fn legacy_dir() -> Option<PathBuf> {
    let base = std::env::var("APPDATA").ok().map(PathBuf::from)?;
    let dir = base.join("sumire");
    if dir.is_dir() {
        Some(dir)
    } else {
        None
    }
}

fn migrate_legacy(dir: &Path) {
    let src = match legacy_dir() {
        Some(s) if s != dir => s,
        _ => return,
    };
    for name in ["settings.txt", "progress.txt", "bookmarks.txt", "library.txt"] {
        let dst = dir.join(name);
        if !dst.exists() {
            let _ = fs::copy(src.join(name), &dst);
        }
    }
    let books = dir.join("books");
    let _ = fs::create_dir_all(&books);
    if let Ok(rd) = fs::read_dir(src.join("books")) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|x| x.eq_ignore_ascii_case("epub")) != Some(true) {
                continue;
            }
            let dst = books.join(e.file_name());
            if !dst.exists() {
                let _ = fs::copy(&p, &dst);
            }
        }
    }
}

pub fn books_dir() -> PathBuf {
    let dir = data_dir().join("books");
    let _ = fs::create_dir_all(&dir);
    dir
}

fn settings_path() -> PathBuf {
    data_dir().join("settings.txt")
}

fn progress_path() -> PathBuf {
    data_dir().join("progress.txt")
}

fn bookmarks_path() -> PathBuf {
    data_dir().join("bookmarks.txt")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bookmark {
    pub chapter: usize,
    pub offset: usize,
    pub label: String,
}

pub struct Bookmarks {
    map: HashMap<String, Vec<Bookmark>>,
}

impl Bookmarks {
    pub fn load() -> Bookmarks {
        let mut map: HashMap<String, Vec<Bookmark>> = HashMap::new();
        if let Ok(txt) = fs::read_to_string(bookmarks_path()) {
            for line in txt.lines() {
                let mut it = line.splitn(4, '|');
                let id = match it.next() {
                    Some(a) if !a.is_empty() => a,
                    _ => continue,
                };
                let ch = it.next().and_then(|v| v.parse::<usize>().ok());
                let off = it.next().and_then(|v| v.parse::<usize>().ok());
                let label = it.next().unwrap_or("").to_string();
                if let (Some(chapter), Some(offset)) = (ch, off) {
                    map.entry(id.to_string()).or_default().push(Bookmark {
                        chapter,
                        offset,
                        label,
                    });
                }
            }
        }
        Bookmarks { map }
    }

    /// 该书签列表（书签面板用）。
    #[allow(dead_code)]
    pub fn list(&self, id: &str) -> &[Bookmark] {
        self.map.get(id).map(|v| v.as_slice()).unwrap_or(&[])
    }

    #[allow(dead_code)]
    pub fn has(&self, id: &str, chapter: usize, offset: usize) -> bool {
        self.list(id)
            .iter()
            .any(|b| b.chapter == chapter && b.offset == offset)
    }

    pub fn add(&mut self, id: &str, chapter: usize, offset: usize, label: String) {
        let label = label.replace('|', " ");
        let v = self.map.entry(id.to_string()).or_default();
        if v
            .iter()
            .any(|b| b.chapter == chapter && b.offset == offset)
        {
            return;
        }
        v.push(Bookmark {
            chapter,
            offset,
            label,
        });
        if v.len() > 200 {
            v.remove(0);
        }
        self.save();
    }

    /// 重绘（改字号 / 窗口尺寸）后页码会变：按当前排版刷新全部书签的文案。
    /// 文案里的章节名也一并刷新（旧版本按章序号臆造的「第 N 章」会被换掉）。
    pub fn relabel(&mut self, id: &str, label: impl Fn(usize, usize) -> String) {
        let mut changed = false;
        if let Some(v) = self.map.get_mut(id) {
            for b in v.iter_mut() {
                let want = label(b.chapter, b.offset).replace('|', " ");
                if want != b.label {
                    b.label = want;
                    changed = true;
                }
            }
        }
        if changed {
            self.save();
        }
    }

    #[allow(dead_code)]
    pub fn remove(&mut self, id: &str, chapter: usize, offset: usize) {
        if let Some(v) = self.map.get_mut(id) {
            v.retain(|b| !(b.chapter == chapter && b.offset == offset));
            if v.is_empty() {
                self.map.remove(id);
            }
            self.save();
        }
    }

    fn save(&self) {
        let mut txt = String::new();
        for (id, list) in &self.map {
            for b in list {
                txt.push_str(&format!(
                    "{id}|{}|{}|{}\n",
                    b.chapter, b.offset, b.label
                ));
            }
        }
        let _ = fs::write(bookmarks_path(), txt);
    }
}

fn highlights_path() -> PathBuf {
    data_dir().join("highlights.txt")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Highlight {
    pub chapter: usize,
    pub start: usize,
    pub end: usize,
    pub note: String,
    /// 该条划线的颜色（添加时在弹窗里选定，逐条记忆）。
    pub color: [u8; 3],
    /// 该条划线的样式：0 直线 / 1 波浪 / 2 点线。
    pub style: u8,
}

/// 划线笔记：按书保存「显示偏移区间 + 附注」，与书签同一持久化口径。
pub struct Highlights {
    map: HashMap<String, Vec<Highlight>>,
}

impl Highlights {
    pub fn load() -> Highlights {
        let mut map: HashMap<String, Vec<Highlight>> = HashMap::new();
        if let Ok(txt) = fs::read_to_string(highlights_path()) {
            for line in txt.lines() {
                let mut it = line.splitn(7, '|');
                let id = match it.next() {
                    Some(a) if !a.is_empty() => a,
                    _ => continue,
                };
                let ch = it.next().and_then(|v| v.parse::<usize>().ok());
                let s = it.next().and_then(|v| v.parse::<usize>().ok());
                let e = it.next().and_then(|v| v.parse::<usize>().ok());
                // 第五段起为「颜色|样式|附注」；旧格式第五段直接是附注，颜色样式用默认值。
                let fifth = it.next().unwrap_or("");
                let color: Vec<u8> = fifth
                    .split(',')
                    .filter_map(|x| x.trim().parse::<u8>().ok())
                    .collect();
                let (color, style, note) = if color.len() == 3 {
                    let style = it.next().and_then(|v| v.parse::<u8>().ok()).unwrap_or(0);
                    let note = it.next().unwrap_or("").to_string();
                    ([color[0], color[1], color[2]], style.min(2), note)
                } else {
                    ([0x2B, 0x6C, 0xB0], 0u8, fifth.to_string())
                };
                if let (Some(chapter), Some(start), Some(end)) = (ch, s, e) {
                    if end > start {
                        map.entry(id.to_string()).or_default().push(Highlight {
                            chapter,
                            start,
                            end,
                            note,
                            color,
                            style,
                        });
                    }
                }
            }
        }
        Highlights { map }
    }

    pub fn list(&self, id: &str) -> &[Highlight] {
        self.map.get(id).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// 当前章节的划线区间（绘制端用），带逐条颜色、样式与是否有笔记。
    pub fn ranges(&self, id: &str, chapter: usize) -> Vec<(usize, usize, [u8; 3], u8, bool)> {
        self.list(id)
            .iter()
            .filter(|h| h.chapter == chapter)
            .map(|h| (h.start, h.end, h.color, h.style, !h.note.is_empty()))
            .collect()
    }

    /// 添加划线；同区间已存在时只更新附注与颜色样式。
    /// 与已有划线重叠时合并成一条（保留原有附注），避免同一段文字叠多条划线。
    pub fn add(
        &mut self,
        id: &str,
        chapter: usize,
        start: usize,
        end: usize,
        note: String,
        color: [u8; 3],
        style: u8,
    ) {
        if end <= start {
            return;
        }
        let note = note.replace(['|', '\n', '\r'], " ");
        let v = self.map.entry(id.to_string()).or_default();
        if let Some(h) = v
            .iter_mut()
            .find(|h| h.chapter == chapter && h.start == start && h.end == end)
        {
            if !note.is_empty() {
                h.note = note;
            }
            h.color = color;
            h.style = style;
            self.save();
            return;
        }
        // 与已有划线有交集就合并成一条（区间取并集，附注保留最长的那条），
        // 避免同一段文字叠出多条互相压盖的划线。
        let (mut start, mut end) = (start, end);
        loop {
            let mut grew = false;
            for h in v.iter() {
                if h.chapter == chapter && h.start < end && start < h.end {
                    if h.start < start {
                        start = h.start;
                        grew = true;
                    }
                    if h.end > end {
                        end = h.end;
                        grew = true;
                    }
                }
            }
            if !grew {
                break;
            }
        }
        let mut kept: Option<(String, [u8; 3], u8)> = None;
        v.retain(|h| {
            let hit = h.chapter == chapter && h.start < end && start < h.end;
            if hit
                && !h.note.is_empty()
                && kept.as_ref().map_or(true, |k| h.note.len() > k.0.len())
            {
                kept = Some((h.note.clone(), h.color, h.style));
            }
            !hit
        });
        let (note, color, style) = match kept {
            Some((old, oc, os)) if note.is_empty() => (old, oc, os),
            _ => (note, color, style),
        };
        v.push(Highlight {
            chapter,
            start,
            end,
            note,
            color,
            style,
        });
        if v.len() > 500 {
            v.remove(0);
        }
        self.save();
    }

    pub fn remove(&mut self, id: &str, chapter: usize, start: usize, end: usize) {
        if let Some(v) = self.map.get_mut(id) {
            v.retain(|h| !(h.chapter == chapter && h.start == start && h.end == end));
            if v.is_empty() {
                self.map.remove(id);
            }
            self.save();
        }
    }

    fn save(&self) {
        let mut txt = String::new();
        for (id, list) in &self.map {
            for h in list {
                txt.push_str(&format!(
                    "{id}|{}|{}|{}|{},{},{}|{}|{}\n",
                    h.chapter, h.start, h.end, h.color[0], h.color[1], h.color[2], h.style, h.note
                ));
            }
        }
        let _ = fs::write(highlights_path(), txt);
    }
}

impl Settings {
    pub fn load() -> Settings {
        let mut s = Settings::default();
        // 主题表版本：旧版日间表末尾有「深色」，现已并入夜间主题表。
        let mut ver = 1u8;
        if let Ok(txt) = fs::read_to_string(settings_path()) {
            for line in txt.lines() {
                let mut it = line.splitn(2, '=');
                let (k, v) = match (it.next(), it.next()) {
                    (Some(k), Some(v)) => (k.trim(), v.trim()),
                    _ => continue,
                };
                match k {
                    "ver" => {
                        if let Ok(x) = v.parse::<u8>() {
                            ver = x;
                        }
                    }
                    "size" => {
                        if let Ok(x) = v.parse::<f32>() {
                            s.size = x.clamp(FONT_SIZE_MIN, FONT_SIZE_MAX);
                        }
                    }
                    "spacing" => {
                        if let Ok(x) = v.parse::<f32>() {
                            s.spacing = x.clamp(SPACING_MIN, SPACING_MAX);
                        }
                    }
                    "img_ratio" => {
                        if let Ok(x) = v.parse::<f32>() {
                            s.img_ratio = x.clamp(0.3, 1.0);
                        }
                    }
                    "theme" => {
                        if let Ok(x) = v.parse::<u8>() {
                            // 旧版：等于日间表长度代表「自定义」配色，这里先原样收下，
                            // 循环结束后按版本号统一换算（见下面的主题表迁移）。
                            s.theme = x;
                        }
                    }
                    "custom_bg" => {
                        let t: Vec<u8> = v
                            .split(',')
                            .filter_map(|x| x.trim().parse::<u8>().ok())
                            .collect();
                        if t.len() >= 3 {
                            s.custom_bg = [t[0], t[1], t[2]];
                        }
                    }
                    "custom_fg" => {
                        let t: Vec<u8> = v
                            .split(',')
                            .filter_map(|x| x.trim().parse::<u8>().ok())
                            .collect();
                        if t.len() >= 3 {
                            s.custom_fg = [t[0], t[1], t[2]];
                        }
                    }
                    "night" => {
                        if let Ok(x) = v.parse::<u8>() {
                            s.night = x.min(crate::render::theme::NIGHT.len() as u8 - 1);
                        }
                    }
                    "night_mode" => s.night_mode = v == "1",
                    // 旧配置用 dark=1 表示深色主题，按夜间模式接上。
                    "dark" => s.night_mode = v == "1",
                    "top" => s.top = v == "1",
                    "swipe_back" => s.swipe_back = v != "0",
                    "zone" => {
                        if let Ok(x) = v.parse::<f32>() {
                            s.zone = x.clamp(ZONE_MIN, ZONE_MAX);
                        }
                    }
                    "ui_scale" => {
                        if let Ok(x) = v.parse::<f32>() {
                            s.ui_scale = x.clamp(UI_SCALE_MIN, UI_SCALE_MAX);
                        }
                    }
                    "hl_color" => {
                        let t: Vec<u8> = v
                            .split(',')
                            .filter_map(|x| x.trim().parse::<u8>().ok())
                            .collect();
                        if t.len() == 3 {
                            s.hl_color = [t[0], t[1], t[2]];
                        }
                    }
                    "hl_style" => {
                        if let Ok(x) = v.parse::<u8>() {
                            s.hl_style = x.min(2);
                        }
                    }
                    "bright" => {
                        if let Ok(x) = v.parse::<f32>() {
                            s.bright = x.clamp(0.25, 1.0);
                        }
                    }
                    "anim" => {
                        if let Ok(x) = v.parse::<u8>() {
                            s.anim = x.min(2);
                        }
                    }
                    "win" => {
                        let t: Vec<i32> = v
                            .split(',')
                            .filter_map(|x| x.trim().parse::<i32>().ok())
                            .collect();
                        if t.len() == 4 && t[2] >= 200 && t[3] >= 150 {
                            s.win = Some([t[0], t[1], t[2], t[3]]);
                        }
                    }
                    "font" => s.font = v.to_string(),
                    "toc_w" => {
                        if let Ok(x) = v.parse::<f32>() {
                            s.toc_w = x.clamp(180.0, 460.0);
                        }
                    }
                    "toc_collapsed" => {
                        s.toc_collapsed = v
                            .split("||")
                            .map(|x| x.trim())
                            .filter(|x| !x.is_empty())
                            .map(|x| x.to_string())
                            .collect();
                    }
                    _ => {}
                }
            }
        }
        let day_len = crate::render::theme::DAY.len() as u8;
        if ver < 2 {
            // 主题表迁移（v1 → v2）：日间表原来有 9 套，末位是「深色」，
            // 下标 9 才是「自定义」；现在「深色」并到夜间表末位，日间表只剩 8 套。
            if s.theme >= 9 {
                s.theme = day_len;
            } else if s.theme == 8 {
                s.night_mode = true;
                s.night = crate::render::theme::NIGHT.len() as u8 - 1;
                s.theme = 0;
            }
        }
        s.theme = s.theme.min(day_len);
        s.night = s.night.min(crate::render::theme::NIGHT.len() as u8 - 1);
        s
    }

    pub fn save(&self) {
        let mut keys: Vec<&String> = self.toc_collapsed.iter().collect();
        keys.sort();
        let collapsed: Vec<&str> = keys.into_iter().map(|s| s.as_str()).collect();
        let win = match self.win {
            Some([x, y, w, h]) => format!("{x},{y},{w},{h}"),
            None => String::new(),
        };
        let txt = format!(
            "ver=2\nsize={}\nspacing={}\nimg_ratio={}\ntheme={}\nnight={}\nnight_mode={}\ncustom_bg={},{},{}\ncustom_fg={},{},{}\ntop={}\nswipe_back={}\nzone={}\nui_scale={}\nhl_color={},{},{}\nhl_style={}\nbright={}\nanim={}\nwin={}\nfont={}\ntoc_w={}\ntoc_collapsed={}\n",
            self.size,
            self.spacing,
            self.img_ratio,
            self.theme,
            self.night,
            if self.night_mode { 1 } else { 0 },
            self.custom_bg[0],
            self.custom_bg[1],
            self.custom_bg[2],
            self.custom_fg[0],
            self.custom_fg[1],
            self.custom_fg[2],
            if self.top { 1 } else { 0 },
            if self.swipe_back { 1 } else { 0 },
            self.zone,
            self.ui_scale,
            self.hl_color[0],
            self.hl_color[1],
            self.hl_color[2],
            self.hl_style,
            self.bright,
            self.anim,
            win,
            self.font,
            self.toc_w,
            collapsed.join("||")
        );
        let _ = fs::write(settings_path(), txt);
    }
}

pub struct Progress {
    map: HashMap<String, (usize, usize, f32)>,
}

impl Progress {
    pub fn load() -> Progress {
        let mut map = HashMap::new();
        if let Ok(txt) = fs::read_to_string(progress_path()) {
            for line in txt.lines() {
                let mut it = line.split('|');
                let id = match it.next() {
                    Some(a) if !a.is_empty() => a,
                    _ => continue,
                };
                let ch = it.next().and_then(|v| v.parse::<usize>().ok());
                let off = it.next().and_then(|v| v.parse::<usize>().ok());
                let pct = it.next().and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
                if let (Some(ch), Some(off)) = (ch, off) {
                    map.insert(id.to_string(), (ch, off, pct.clamp(0.0, 1.0)));
                }
            }
        }
        Progress { map }
    }

    pub fn get(&self, id: &str) -> Option<(usize, usize)> {
        self.map.get(id).map(|v| (v.0, v.1))
    }

    pub fn percent(&self, id: &str) -> Option<f32> {
        self.map.get(id).map(|v| v.2)
    }

    pub fn set(&mut self, id: &str, chapter: usize, offset: usize, percent: f32) {
        self.map
            .insert(id.to_string(), (chapter, offset, percent.clamp(0.0, 1.0)));
        self.save();
    }

    fn save(&self) {
        let mut txt = String::new();
        for (id, (ch, off, pct)) in &self.map {
            txt.push_str(&format!("{id}|{ch}|{off}|{pct:.4}\n"));
        }
        let _ = fs::write(progress_path(), txt);
    }
}

pub fn copy_into_library(src: &Path) -> Option<PathBuf> {
    let name = src.file_name()?.to_os_string();
    let dst = books_dir().join(name);
    if src == dst {
        return Some(dst);
    }
    if fs::copy(src, &dst).is_ok() {
        Some(dst)
    } else {
        Some(src.to_path_buf())
    }
}