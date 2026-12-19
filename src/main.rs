mod app;
mod epub;
mod layout;
mod library;
mod reader;
mod render;
mod settings;
mod text;

use std::io::Read;

/// 诊断用的堆计数分配器：`SUMIRE_MEM=1` 时统计存活字节数与峰值。
/// 关掉时每次分配只多一次 relaxed 读，不会和计数原子抢同一条缓存行。
struct CountAlloc;

static MEM_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static MEM_LIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static MEM_PEAK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn mem_on() -> bool {
    MEM_ON.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn mem_heap_on() -> bool {
    mem_on()
}

unsafe impl std::alloc::GlobalAlloc for CountAlloc {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
        let p = std::alloc::System.alloc(l);
        if mem_on() && !p.is_null() {
            let live = MEM_LIVE.fetch_add(l.size(), std::sync::atomic::Ordering::Relaxed) + l.size();
            MEM_PEAK.fetch_max(live, std::sync::atomic::Ordering::Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
        if mem_on() {
            MEM_LIVE.fetch_sub(l.size(), std::sync::atomic::Ordering::Relaxed);
        }
        std::alloc::System.dealloc(p, l);
    }

    unsafe fn realloc(
        &self,
        p: *mut u8,
        l: std::alloc::Layout,
        new: usize,
    ) -> *mut u8 {
        let q = std::alloc::System.realloc(p, l, new);
        if mem_on() && !q.is_null() {
            if new >= l.size() {
                let d = new - l.size();
                let live = MEM_LIVE.fetch_add(d, std::sync::atomic::Ordering::Relaxed) + d;
                MEM_PEAK.fetch_max(live, std::sync::atomic::Ordering::Relaxed);
            } else {
                MEM_LIVE.fetch_sub(l.size() - new, std::sync::atomic::Ordering::Relaxed);
            }
        }
        q
    }
}

#[global_allocator]
static ALLOC: CountAlloc = CountAlloc;

/// 当前堆占用（字节, 峰值字节）。`SUMIRE_MEM=1` 时才有意义。
pub fn mem_heap() -> (usize, usize) {
    (
        MEM_LIVE.load(std::sync::atomic::Ordering::Relaxed),
        MEM_PEAK.load(std::sync::atomic::Ordering::Relaxed),
    )
}

/// 打印某个阶段的堆占用。`SUMIRE_MEM=1` 时有效，用来定位内存被谁吃掉。
pub fn mem_stage(tag: &str) {
    if !mem_on() {
        return;
    }
    let (live, peak) = mem_heap();
    eprintln!(
        "mem: [{tag}] 堆 {:.1}MB (峰 {:.1}MB)",
        live as f64 / (1 << 20) as f64,
        peak as f64 / (1 << 20) as f64
    );
}

fn main() {
    if std::env::var_os("SUMIRE_MEM").is_some() {
        MEM_ON.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 2 && args[1].starts_with("--") {
        match args[1].as_str() {
            "--dump" => {
                if args.len() < 3 {
                    usage();
                    return;
                }
                dump(&args[2], args.len() > 3 && args[3] == "--full");
                return;
            }
            "--layout" => {
                if args.len() < 3 {
                    usage();
                    return;
                }
                let mut size = 19.0f32;
                let mut width = 600.0f32;
                let mut avail_h = 800.0f32;
                let mut i = 3;
                while i < args.len() {
                    match args[i].as_str() {
                        "--size" if i + 1 < args.len() => {
                            size = args[i + 1].parse().unwrap_or(size);
                            i += 2;
                        }
                        "--width" if i + 1 < args.len() => {
                            width = args[i + 1].parse().unwrap_or(width);
                            i += 2;
                        }
                        "--height" if i + 1 < args.len() => {
                            avail_h = args[i + 1].parse().unwrap_or(avail_h);
                            i += 2;
                        }
                        _ => i += 1,
                    }
                }
                layout_dump(&args[2], size, width, avail_h);
                return;
            }
            "--glyph" => {
                let s = args.get(2).cloned().unwrap_or_else(|| "口永A".to_string());
                let px: f32 = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(48.0);
                glyph_probe(&s, px);
                return;
            }
            "--toc" => {
                if args.len() < 3 {
                    usage();
                    return;
                }
                toc_probe(&args[2]);
                return;
            }
            "--ink" => {
                let path = args.get(2).cloned().unwrap_or_default();
                let name = args.get(3).cloned().unwrap_or_default();
                ink_probe(&path, &name);
                return;
            }
            _ => {
                usage();
                return;
            }
        }
    }

    let path = args.get(1).map(std::path::PathBuf::from);
    if let Err(e) = app::run(path) {
        eprintln!("启动失败: {e}");
    }
}

fn usage() {
    println!("usage:");
    println!("  sumire [book.epub]");
    println!("  sumire-epub-rs --dump <book.epub|file.xhtml> [--full]");
    println!("  sumire-epub-rs --layout <book.epub|file.xhtml> [--size N] [--width N] [--height N]");
    println!("  sumire-epub-rs --glyph <chars> [px]");
    println!("  sumire-epub-rs --toc <book.epub>");
    println!("  sumire-epub-rs --ink <book.epub> <image-path>");
}

/// 墨迹化探针：按深色主题（字色 E6E6E6 / 底色 1E1E1E）重绘小图并打印灰度图，核对 gaiji 字形是否可辨。
fn ink_probe(path: &str, name: &str) {
    let bytes = match std::fs::File::open(path)
        .ok()
        .and_then(|f| zip::ZipArchive::new(f).ok())
        .and_then(|mut z| {
            let mut buf = Vec::new();
            let mut f = z.by_name(name).ok()?;
            f.read_to_end(&mut buf).ok()?;
            Some(buf)
        }) {
        Some(b) => b,
        None => {
            eprintln!("读取失败: {name}");
            return;
        }
    };
    let ink = Some(([0xE6, 0xE6, 0xE6], [0x1E, 0x1E, 0x1E]));
    let pm = match render::decode_pixmap(&bytes, ink) {
        Some(p) => p,
        None => {
            eprintln!("解码失败: {name}");
            return;
        }
    };
    let w = pm.width();
    let h = pm.height();
    println!("{name} {w}x{h}");
    for y in 0..h {
        let mut row = String::new();
        for x in 0..w {
            let c = pm.pixels()[(y * w + x) as usize];
            let v = c.red();
            row.push(if v < 40 {
                ' '
            } else if v < 120 {
                '.'
            } else if v < 220 {
                '+'
            } else {
                '#'
            });
        }
        println!("{row}");
    }
}

/// 目录探针：打印章节清单与目录层级（按全角空格缩进，与侧边栏口径一致）。
fn toc_probe(path: &str) {
    let book = match epub::Book::open(std::path::Path::new(path)) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("打开失败: {e}");
            return;
        }
    };
    println!("title: {}", book.title);
    println!("chapters: {}", book.chapters.len());
    for (i, ch) in book.chapters.iter().enumerate() {
        println!("  [{i}] {} -> {}", ch.name, ch.title);
    }
    fn walk(nodes: &[epub::TocNode], depth: usize) {
        for n in nodes {
            println!(
                "{}{} | {}",
                "\u{3000}".repeat(depth),
                n.title,
                n.href
            );
            walk(&n.children, depth + 1);
        }
    }
    walk(&book.toc, 0);
}

fn glyph_probe(s: &str, px: f32) {
    use ab_glyph::Font as _;
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    println!("faces: {}", db.faces().count());
    for name in ["Microsoft YaHei", "SimSun", "Segoe UI", "Cambria", "Times New Roman"] {
        let hit = db.query(&fontdb::Query {
            families: &[fontdb::Family::Name(name)],
            ..Default::default()
        });
        match hit {
            Some(id) => {
                let f = db.face(id).unwrap();
                println!("{name} -> {:?} idx {} weight {}", f.families, f.index, f.weight.0);
            }
            None => println!("{name} -> MISSING"),
        }
    }
    let fonts = match render::glyph::load(std::sync::Arc::new(db), px, None, None) {
        Some(f) => f,
        None => {
            println!("font load failed");
            return;
        }
    };
    println!(
        "ascent {:.2} descent {:.2} gap {:.2}",
        fonts.ascent_at(px),
        fonts.descent_at(px),
        fonts.line_gap_at(px)
    );
    println!(
        "cjk upem {:?} height {:.1} gid(口) {}",
        fonts.cjk.units_per_em(),
        fonts.cjk.height_unscaled(),
        fonts.cjk.glyph_id('口').0
    );
    if let Some(latin) = &fonts.latin {
        println!(
            "latin upem {:?} height {:.1} gid(A) {}",
            latin.units_per_em(),
            latin.height_unscaled(),
            latin.glyph_id('A').0
        );
    }
    for ch in s.chars() {
        let adv = fonts.advance_at(px, ch);
        let path = fonts.outline_at(px, ch);
        println!("char {ch:?} adv {adv:.2} path_segments {:?}", path.as_ref().map(|p| p.len()));
        let w = (px * 1.6).ceil() as u32;
        let h = (px * 2.0).ceil() as u32;
        let mut pm = tiny_skia::Pixmap::new(w, h).unwrap();
        pm.fill(tiny_skia::Color::WHITE);
        if let Some(p) = path {
            let t = tiny_skia::Transform::from_translate(px * 0.1, px * 1.6);
            let mut paint = tiny_skia::Paint::default();
            paint.set_color(tiny_skia::Color::BLACK);
            paint.anti_alias = true;
            pm.fill_path(&p, &paint, tiny_skia::FillRule::Winding, t, None);
        }
        for y in 0..h {
            let mut row = String::new();
            for x in 0..w {
                let c = pm.pixels()[(y * w + x) as usize];
                let v = c.red();
                row.push(if v < 40 {
                    '#'
                } else if v < 120 {
                    '+'
                } else if v < 220 {
                    '.'
                } else {
                    ' '
                });
            }
            println!("{row}");
        }
    }
}

fn fake_char_w(ch: char, size: f32) -> f32 {
    if text::is_zero_w(ch) {
        0.0
    } else if text::is_wide(ch) {
        size
    } else if ch == ' ' {
        size * 0.28
    } else if (ch as u32) < 0x7f {
        size * 0.55
    } else {
        size * 0.62
    }
}

fn fake_style(size: f32) -> layout::StyleMetrics {
    layout::StyleMetrics::new(size, size * 0.9, size * 0.25, size * 1.15, move |t: &str| {
        let mut w = 0.0f32;
        for ch in t.chars() {
            w += fake_char_w(ch, size);
        }
        w
    })
}

fn fake_styles(size: f32) -> layout::StyleMap {
    let rt = (size - 3.0).max(7.0);
    let scales = [1.45f32, 1.30, 1.18, 1.10, 1.04, 1.0];
    let mut m: layout::StyleMap = std::collections::HashMap::new();
    for name in ["base", "bold", "italic", "bold_italic"] {
        m.insert(name.to_string(), fake_style(size));
    }
    for name in ["rt", "rt_bold"] {
        m.insert(name.to_string(), fake_style(rt));
    }
    for (i, k) in scales.iter().enumerate() {
        let s = render::py_round(size * k).max(7.0);
        m.insert(format!("h{}", i + 1), fake_style(s));
    }
    m
}

fn fmt4(v: f32) -> String {
    let v = if v == 0.0 { 0.0 } else { v };
    format!("{:.2}", v)
}

fn esc(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '|' => out.push_str("\\|"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\x{:02X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn layout_dump(path: &str, size: f32, width: f32, avail_h: f32) {
    let book = epub::Book::open(std::path::Path::new(path)).ok();
    for (name, source) in load_sources(path) {
        let view = text::build_reader_view(&source);
        let styles = fake_styles(size);
        let em = styles
            .get("base")
            .map(|s| s.ascent.trunc() + s.descent.trunc())
            .unwrap_or(20.0);
        let dims = match (&book, book.as_ref().and_then(|b| b.chapter_by_href(&name))) {
            (Some(b), Some(ci)) => view
                .images
                .iter()
                .filter_map(|(_, src)| {
                    let (_, w, h) = render::decode_rgba(&b.read_relative(ci, src)?)?;
                    Some((src.clone(), (w as f32, h as f32)))
                })
                .collect(),
            _ => std::collections::HashMap::new(),
        };
        let boxes = reader::boxes_for(&view, width, reader::PAD_X, avail_h, em, &dims);
        let style_ranges: Vec<(usize, usize, String)> = if view.styles.is_empty() {
            view.headings
                .iter()
                .map(|&(a, b, lv)| (a, b, format!("h{}", lv)))
                .collect()
        } else {
            view.styles.clone()
        };
        let engine = layout::LayoutEngine::new(fake_styles(size));
        let lay = engine.layout(
            &view.text,
            &boxes,
            &style_ranges,
            width,
            "base",
            "rt",
            1.0,
            15.0,
            14.0,
            1.0,
            1.0,
            &view.emph,
        );
        println!("### {name}");
        println!(
            "S|{}|{}|{}|{}",
            view.text.len(),
            lay.lines.len(),
            fmt4(lay.total_height),
            boxes.len()
        );
        for ln in &lay.lines {
            println!(
                "L|{}|{}|{}|{}|{}|{}|{}|{}",
                ln.index,
                fmt4(ln.y_top),
                fmt4(ln.baseline),
                fmt4(ln.height),
                ln.start,
                ln.end,
                fmt4(ln.emph_y),
                fmt4(ln.emph_r)
            );
            for c in &ln.cells {
                if let Some(b) = &c.r#box {
                    println!(
                        "C|box|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
                        fmt4(c.x),
                        fmt4(c.width),
                        c.start,
                        c.end,
                        c.style,
                        fmt4(c.top),
                        fmt4(c.bottom),
                        fmt4(c.rt_baseline),
                        fmt4(b.width),
                        fmt4(b.height),
                        fmt4(b.base_width),
                        fmt4(b.rt_width),
                        fmt4(b.rt_height),
                        esc(&b.base_text),
                        esc(&b.rt_text)
                    );
                } else {
                    println!(
                        "C|text|{}|{}|{}|{}|{}|{}|{}|{}|{}",
                        fmt4(c.x),
                        fmt4(c.width),
                        c.start,
                        c.end,
                        c.style,
                        fmt4(c.top),
                        fmt4(c.bottom),
                        fmt4(c.rt_baseline),
                        esc(&c.text)
                    );
                }
            }
        }
        let tops = lay.page_tops(800.0, 14.0);
        let tp: Vec<String> = tops.iter().map(|v| fmt4(*v)).collect();
        println!("P|{}", tp.join(","));
        let n = view.text.len();
        let rects = lay.rects_for_range(0, n);
        let rs: Vec<String> = rects
            .iter()
            .map(|&(x, y, w, h)| format!("{},{},{},{}", fmt4(x), fmt4(y), fmt4(w), fmt4(h)))
            .collect();
        println!("R0|{}", rs.join(";"));
        let rects = lay.rects_for_range(n / 4, n * 3 / 4);
        let rs: Vec<String> = rects
            .iter()
            .map(|&(x, y, w, h)| format!("{},{},{},{}", fmt4(x), fmt4(y), fmt4(w), fmt4(h)))
            .collect();
        println!("R1|{}", rs.join(";"));
        let mut q = Vec::new();
        for y in [50.0f32, 200.0, 400.0, 600.0, 900.0] {
            for x in [20.0f32, 150.0, 400.0, 700.0] {
                q.push(format!("{}", lay.offset_at(x, y)));
            }
        }
        println!("A|{}", q.join(","));
        let mut q = Vec::new();
        for off in [0usize, n / 3, n / 2, n - 1] {
            q.push(format!("{}", lay.line_of_offset(off).unwrap_or(0)));
            q.push(fmt4(lay.offset_y(off)));
        }
        println!("Q|{}", q.join(","));
    }
}

fn load_sources(path: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let lower = path.to_lowercase();
    if lower.ends_with(".epub") || lower.ends_with(".zip") {
        let file = match std::fs::File::open(path) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("open failed: {e}");
                return out;
            }
        };
        let mut zip = match zip::ZipArchive::new(file) {
            Ok(z) => z,
            Err(e) => {
                eprintln!("zip failed: {e}");
                return out;
            }
        };
        let mut names: Vec<String> = Vec::new();
        for i in 0..zip.len() {
            if let Some(Ok(n)) = zip.name_for_index(i) {
                let n = n.to_string();
                if is_markup(&n) {
                    names.push(n);
                }
            }
        }
        names.sort();
        for name in names {
            let mut s = String::new();
            if let Ok(mut f) = zip.by_name(&name) {
                if f.read_to_string(&mut s).is_err() {
                    continue;
                }
            } else {
                continue;
            }
            out.push((name, s));
        }
        return out;
    }
    match std::fs::read_to_string(path) {
        Ok(s) => out.push((path.to_string(), s)),
        Err(e) => eprintln!("read failed: {e}"),
    }
    out
}

fn dump(path: &str, full: bool) {
    let lower = path.to_lowercase();
    if lower.ends_with(".epub") || lower.ends_with(".zip") {
        let file = match std::fs::File::open(path) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("open failed: {e}");
                return;
            }
        };
        let mut zip = match zip::ZipArchive::new(file) {
            Ok(z) => z,
            Err(e) => {
                eprintln!("zip failed: {e}");
                return;
            }
        };
        let mut names: Vec<String> = Vec::new();
        for i in 0..zip.len() {
            if let Some(Ok(n)) = zip.name_for_index(i) {
                let n = n.to_string();
                if is_markup(&n) {
                    names.push(n);
                }
            }
        }
        names.sort();
        for name in names {
            let mut s = String::new();
            if let Ok(mut f) = zip.by_name(&name) {
                if f.read_to_string(&mut s).is_err() {
                    continue;
                }
            } else {
                continue;
            }
            report(&name, &s, full);
        }
        return;
    }
    match std::fs::read_to_string(path) {
        Ok(s) => report(path, &s, full),
        Err(e) => eprintln!("read failed: {e}"),
    }
}

fn is_markup(name: &str) -> bool {
    let l = name.to_lowercase();
    l.ends_with(".xhtml") || l.ends_with(".html") || l.ends_with(".htm")
}

fn report(name: &str, source: &str, full: bool) {
    let v = text::build_reader_view(source);
    println!(
        "{}\tchars={}\trubies={}\theadings={}\timages={}\trules={}\tstyles={}\tdeco={}\temph={}",
        name,
        v.text.len(),
        v.rubies.len(),
        v.headings.len(),
        v.images.len(),
        v.rules.len(),
        v.styles.len(),
        v.deco.len(),
        v.emph.len()
    );
    if full {
        println!("### {name}");
        println!("TEXT:{}", v.text_string());
        let map: Vec<String> = v.src_map.iter().map(|m| m.to_string()).collect();
        println!("MAP:{}", map.join(","));
        let ru: Vec<String> = v
            .rubies
            .iter()
            .map(|u| format!("{}|{}|{}|{}|{}", u.start, u.base, u.rt, u.src, u.src_end))
            .collect();
        println!("RUBY:{}", ru.join(";"));
        let hd: Vec<String> = v.headings.iter().map(|(a, b, l)| format!("{a}-{b}-{l}")).collect();
        println!("HEAD:{}", hd.join(";"));
        let st: Vec<String> = v.styles.iter().map(|(a, b, s)| format!("{a}-{b}-{s}")).collect();
        println!("STYLE:{}", st.join(";"));
        let de: Vec<String> = v.deco.iter().map(|(a, b, s)| format!("{a}-{b}-{s}")).collect();
        println!("DECO:{}", de.join(";"));
        let em: Vec<String> = v.emph.iter().map(|(a, b)| format!("{a}-{b}")).collect();
        println!("EMPH:{}", em.join(";"));
        let im: Vec<String> = v.images.iter().map(|(a, s)| format!("{a}|{s}")).collect();
        println!("IMG:{}", im.join(";"));
        let rl: Vec<String> = v.rules.iter().map(|r| r.to_string()).collect();
        println!("RULE:{}", rl.join(","));
    }
}