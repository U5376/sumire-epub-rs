//! 命令行探针（`--dump` / `--layout` / `--glyph` / `--toc` / `--ink`）。
//! 桌面开发期用的调试入口，Android 上不会调用。

use std::io::Read;

use crate::{app, epub, layout, reader, render, text};


/// 桌面命令行入口。
pub fn main_entry() {
    crate::mem_init_from_env();
    // 缓存预算按设备档位定：桌面 96MB 插图 / 8 页纹理，安卓低端自动降档。
    crate::budget::init();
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
            "--shot" => {
                #[cfg(not(target_os = "android"))]
                {
                    let dir = args.get(2).cloned().unwrap_or_else(|| "shots".to_string());
                    let book = args.get(3).cloned();
                    shot_probe(&dir, book);
                }
                #[cfg(target_os = "android")]
                eprintln!("--shot 仅桌面端可用");
                return;
            }
            "--uitest" => {
                #[cfg(not(target_os = "android"))]
                {
                    let dir = args.get(2).cloned().unwrap_or_else(|| "uitest".to_string());
                    let book = args.get(3).cloned();
                    uitest(&dir, book);
                }
                #[cfg(target_os = "android")]
                eprintln!("--uitest 仅桌面端可用");
                return;
            }            "--ink" => {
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
    println!("  sumire-epub-rs --shot <outdir> [book.epub]   (离屏渲染若干界面截图，自测用)");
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
// ---------------- 离屏截图探针（`--shot`） ----------------
// 只为开发期验 UI：构造一个不建窗口的 App（NullPresenter + 内存 CpuSurface），
// 逐状态渲染成 PNG。不写用户进度/设置/书库。
#[cfg(not(target_os = "android"))]
fn shot_probe(out: &str, book: Option<String>) {
    use crate::app::{App, DragTurn, Gfx, View};
    use crate::platform::cpu::CpuSurface;
    use crate::platform::Presenter;
    use std::path::{Path, PathBuf};

    struct NullP {}
    impl Presenter for NullP {
        fn size(&self) -> (u32, u32) {
            (0, 0)
        }
        fn resize(&mut self, _w: u32, _h: u32) -> bool {
            true
        }
        fn present(&mut self, _s: &CpuSurface, _d: crate::platform::cpu::Rect) -> bool {
            true
        }
    }

    let outdir = PathBuf::from(out);
    let _ = std::fs::create_dir_all(&outdir);

    let (logical_w, logical_h, density) = (412.0f32, 892.0f32, 2.25f32);
    let sw = (logical_w * density) as u32;
    let sh = (logical_h * density) as u32;

    let mut app = App::new();
    app.lib_rx = None;
    app.lib = crate::library::Library::scan();
    app.density = density;
    app.settings.ui_scale = 1.0;
    app.settings.anim = 1; // 仿真
    app.gfx = Some(Gfx {
        presenter: Box::new(NullP {}),
        surface: CpuSurface::new(sw, sh),
    });
    app.client_px = (sw, sh);
    let base_px = app.settings.size * (96.0 / 72.0);
    let fam = if app.settings.font.is_empty() {
        None
    } else {
        Some(app.settings.font.as_str())
    };
    let fonts = match crate::render::glyph::load(app.font_db.clone(), base_px, fam, fam) {
        Some(f) => f,
        None => {
            eprintln!("字体加载失败");
            return;
        }
    };
    let renderer = crate::render::Renderer::new(fonts);
    app.prefetcher = Some(crate::render::prefetch::PagePrefetcher::new(
        renderer.fonts.clone(),
        renderer.store.clone(),
    ));
    app.renderer = Some(renderer);

    fn frame(app: &mut App, path: Option<&Path>) {
        app.time = app.now();
        app.input.time = app.time;
        app.ui_tick(app.time);
        let fonts = app.renderer.as_ref().unwrap().fonts.clone();
        let mut gfx = app.gfx.take().unwrap();
        let mut input = std::mem::take(&mut app.input);
        let us = app.settings.ui_scale.clamp(0.5, 3.0);
        let t_ui = if std::env::var_os("SUMIRE_T").is_some() { Some(std::time::Instant::now()) } else { None };
        {
            let mut ui = crate::ui::Ui::begin(
                &mut gfx.surface,
                &fonts,
                app.density,
                us,
                &mut input,
            );
            app.build_ui(&mut ui);
            ui.finish();
        }
        if let Some(t0) = t_ui {
            eprintln!("frame {:?}: {:.1} ms", path.and_then(|p| p.file_name()), t0.elapsed().as_secs_f64() * 1000.0);
        }
        app.input = input;
        app.gfx = Some(gfx);
        if let Some(p) = path {
            let g = app.gfx.as_ref().unwrap();
            let (w, h) = g.surface.size();
            let data = g.surface.pixels();
            let mut rgba = Vec::with_capacity(data.len());
            for px in data.chunks_exact(4) {
                let a = px[3] as u32;
                let un = |c: u8| -> u8 {
                    if a == 0 {
                        0
                    } else {
                        ((c as u32 * 255 / a).min(255)) as u8
                    }
                };
                rgba.push(un(px[0]));
                rgba.push(un(px[1]));
                rgba.push(un(px[2]));
                rgba.push(255);
            }
            match image::RgbaImage::from_raw(w, h, rgba) {
                Some(img) => {
                    if let Err(e) = img.save_with_format(p, image::ImageFormat::Png) {
                        eprintln!("保存失败 {}: {e}", p.display());
                    } else {
                        println!("shot {}", p.display());
                    }
                }
                None => eprintln!("像素缓冲尺寸不符"),
            }
        }
    }

    // 1) 书架
    frame(&mut app, Some(&outdir.join("01_shelf.png")));
    // 2) 我的
    app.shelf_tab = 1;
    frame(&mut app, Some(&outdir.join("02_my.png")));
    app.shelf_tab = 0;
    // 3) 详情
    if let Some(e) = app.lib.entries.first().cloned() {
        app.view = View::Detail(e.path.clone());
        frame(&mut app, Some(&outdir.join("03_detail.png")));
        app.view = View::Shelf;
    }

    // 4) 打开一本书（手动装填，避免写入书库）
    let book_path = book.unwrap_or_else(|| {
        r"C:\GitHub\sumire-epub-rs\dist\books\混合测试用.epub".to_string()
    });
    let op = Path::new(&book_path);
    match crate::epub::Book::open(op) {
        Ok(b) => {
            let styles = app.renderer.as_mut().unwrap().build_styles(app.settings.size);
            let (w, h) = (sw as f32 / density, sh as f32 / density);
            let mut rd = crate::reader::Reader::new(b, styles, w.max(1.0), h.max(1.0));
            rd.spacing = app.settings.spacing;
            rd.para_gap = app.settings.para_gap;
            rd.pad_x = app.settings.pad_x;
            rd.pad_y = app.settings.pad_y;
            rd.indent = app.settings.indent.round() as usize;
            rd.zone = app.settings.zone;
            rd.load_chapter(0);
            rd.relayout(None);
            rd.snap_to_page();
            // 探针里不等后台逐帧统计：直接把全书页码一次算完（真机是 ui_tick 每帧 6ms 扫）
            for _ in 0..400 {
                if !rd.pages_pending() {
                    break;
                }
                let _ = rd.book_page();
            }
            app.cur_key = "__shot__".to_string();
            app.reader = Some(rd);
            app.reading = true;
            app.canvas_key = None;
            frame(&mut app, Some(&outdir.join("04_read.png")));

            // 5) 菜单栏
            app.bars_shown = true;
            app.bars_t = 1.0;
            frame(&mut app, Some(&outdir.join("05_bars.png")));

            // 6) 底部设置面板（三页：亮度主题 / 字号排版 / 翻页操作）
            app.show_panel = true;
            app.panel_t = 1.0;
            for (i, name) in ["06_panel_bright.png", "07_panel_font.png", "08_panel_turn.png"].iter().enumerate() {
                app.panel_page = i;
                app.panel_scroll = 0.0;
                app.typo_edit = false;
                app.theme_edit = false;
                frame(&mut app, Some(&outdir.join(name)));
            }
            // 6a) 自定义主题子面板（色板 + HSV 自选颜色；日间）
            app.panel_page = 0;
            app.theme_edit = true;
            app.panel_scroll = 0.0;
            app.theme_pick_fg = false;
            app.theme_h = 38.0;
            app.theme_s = 0.06;
            app.theme_v = 0.96;
            frame(&mut app, Some(&outdir.join("06b_theme_custom.png")));
            app.theme_edit = false;
            app.panel_scroll = 0.0;
            // 6b) 自定义排版子面板
            app.panel_page = 1;
            app.typo_edit = true;
            app.panel_scroll = 0.0;
            frame(&mut app, Some(&outdir.join("08b_typo_custom.png")));
            app.typo_edit = false;
            app.show_panel = false;
            app.panel_t = 0.0;
            // 6c) 进度条浮窗（松手后留 3 秒、带返回按钮）
            app.bars_shown = true;
            app.bars_t = 1.0;
            app.seek_from = Some((0, 0, app.time));
            frame(&mut app, Some(&outdir.join("08c_seek_pop.png")));
            app.seek_from = None;
            app.bars_shown = false;
            app.bars_t = 0.0;
            // 6d) 划线笔记浮窗（选区下方）
            if let Some(r) = app.reader.as_mut() {
                r.sel = Some((20, 38));
            }
            app.note_edit = Some(crate::app::NoteEdit {
                ch: 0,
                a: 20,
                b: 38,
                seed: None,
                text: crate::ui::Edit::default(),
                color: app.settings.hl_color,
                style: app.settings.hl_style,
                scroll: 0.0,
                carried: false,
                active: true,
            });
            app.note_pos = Some(crate::ui::Pos { x: 206.0, y: 300.0 });
            app.note_focus = false;
            app.canvas_key = None;
            frame(&mut app, Some(&outdir.join("08d_note_pop.png")));
            app.note_edit = None;
            app.note_pos = None;
            if let Some(r) = app.reader.as_mut() {
                r.sel = None;
            }
            // 7) 目录 / 书签 / 笔记抽屉
            app.sidebar = true;
            app.sidebar_t = 1.0;
            for (i, name) in ["10_toc.png", "11_marks.png", "12_notes.png"].iter().enumerate() {
                app.toc_tab = i as u8;
                frame(&mut app, Some(&outdir.join(name)));
            }
            app.sidebar = false;
            app.sidebar_t = 0.0;

            // 8) 搜索整屏
            app.show_search = true;
            app.search_q = "的".to_string();
            app.search_edit.set("的");
            app.search_dirty = true;
            frame(&mut app, Some(&outdir.join("13_search.png")));
            app.show_search = false;

            // 9) 更多设置（从面板进入）及子页
            app.settings_open = true;
            app.settings_sub = 0;
            app.settings_scroll = 0.0;
            frame(&mut app, Some(&outdir.join("14_settings.png")));
            app.settings_sub = 1;
            app.settings_scroll = 0.0;
            frame(&mut app, Some(&outdir.join("15_settings_fonts.png")));
            app.settings_sub = 2;
            frame(&mut app, Some(&outdir.join("16_settings_backups.png")));
            app.settings_sub = 3;
            frame(&mut app, Some(&outdir.join("17_settings_slots.png")));
            app.settings_sub = 0;
            app.settings_open = false;

            // 10) 翻页动画中间帧（仿真卷页往左拖 35% 宽）
            app.bars_shown = false;
            app.bars_t = 0.0;
            app.time = app.now();
            app.input.time = app.time;
            let fw = w;
            let fh = fw * 892.0 / 412.0;
            if let Some(r) = app.reader.as_mut() {
                r.sel = None;
                r.load_chapter(0);
                r.relayout(None);
                r.snap_to_page();
            }
            app.canvas_key = None;
            app.canvas = None;
            app.canvas_missing = None;
            frame(&mut app, None);
            let neigh = app.ensure_neighbor_pic(1, app.density.max(0.5), false);
            let (nk, np) = match neigh {
                Some(v) => (Some(v.0), Some(v.1)),
                None => (None, None),
            };
            app.input.down = true;
            let fx = -fw * 0.35;
            app.drag_turn = Some(DragTurn {
                dir: 1,
                fx,
                apex: fx,
                vx: -300.0,
                vx_t: app.time,
                touch_x: fw * 0.55,
                touch_y: fh * 0.70,
                is_bottom: true,
                neighbor: np,
                neighbor_key: nk,
                alt: None,
                alt_key: None,
                switched: false,
                wait_start: app.time,
                release: None,
            });
            frame(&mut app, Some(&outdir.join("18_peel_next.png")));
            app.drag_turn = None;
            app.input.down = false;

            // 11) 上一页方向（dir = -1）：先落到第 2 页
            if let Some(r) = app.reader.as_mut() {
                r.goto_page(1);
            }
            app.canvas_key = None;
            app.canvas = None;
            frame(&mut app, None);
            let neigh = app.ensure_neighbor_pic(-1, app.density.max(0.5), false);
            let (nk, np) = match neigh {
                Some(v) => (Some(v.0), Some(v.1)),
                None => (None, None),
            };
            app.input.down = true;
            let fx = fw * 0.35;
            app.drag_turn = Some(DragTurn {
                dir: -1,
                fx,
                apex: fx,
                vx: 300.0,
                vx_t: app.time,
                touch_x: fw * 0.45,
                touch_y: fh * 0.70,
                is_bottom: true,
                neighbor: np,
                neighbor_key: nk,
                alt: None,
                alt_key: None,
                switched: false,
                wait_start: app.time,
                release: None,
            });
            frame(&mut app, Some(&outdir.join("19_peel_prev.png")));
            app.drag_turn = None;
            app.input.down = false;

            // 12) 滑动动画中间帧
            app.settings.anim = 0;
            let nn = app.ensure_neighbor_pic(1, app.density.max(0.5), false).map(|v| v.1);
            app.time = app.now();
            app.turn = Some(crate::app::TurnAnim {
                dir: 1,
                t0: app.time - 0.09,
                dur: 0.22,
                neighbor: nn,
                neighbor_key: None,
                wait_start: app.time,
            });
            app.input.time = app.time - 0.09;
            frame(&mut app, Some(&outdir.join("20_slide_mid.png")));
            app.turn = None;
            app.settings.anim = 1;

            // 13) 夜间第 2 个主题（#001622 底 / #204353 字 / #1A3A49 页眉页脚）：阅读页 / 菜单 / 面板
            app.settings.night_mode = true;
            app.settings.night = 1;
            app.bars_shown = false;
            app.bars_t = 0.0;
            app.canvas_key = None;
            app.canvas = None;
            frame(&mut app, Some(&outdir.join("21_night_read.png")));
            app.bars_shown = true;
            app.bars_t = 1.0;
            app.canvas_key = None;
            app.canvas = None;
            frame(&mut app, Some(&outdir.join("21b_night_bars.png")));
            app.show_panel = true;
            app.panel_t = 1.0;
            app.panel_page = 0;
            app.panel_scroll = 0.0;
            frame(&mut app, Some(&outdir.join("22_night_panel.png")));
            app.show_panel = false;
            app.panel_t = 0.0;
            app.bars_shown = false;
            app.bars_t = 0.0;
            app.settings.night_mode = false;
            app.settings.night = 0;
        }
        Err(e) => eprintln!("打开测试书失败: {e}"),
    }
    app.reading = false;
    app.reader = None;
    app.cur_key.clear();
    println!("done");
}

/// 交互自测：离屏模拟指针事件（点按 / 拖动 / 长按）跑完整 UI 帧，断言状态并截关键帧。
/// 用法：`sumire --uitest <outdir> [book]`；FAIL 行即回归项。
#[cfg(not(target_os = "android"))]
fn uitest(out: &str, book: Option<String>) {
    use crate::app::{App, Gfx};
    use crate::platform::cpu::CpuSurface;
    use crate::platform::Presenter;
    use std::path::PathBuf;

    struct NullP {}
    impl Presenter for NullP {
        fn size(&self) -> (u32, u32) {
            (0, 0)
        }
        fn resize(&mut self, _w: u32, _h: u32) -> bool {
            true
        }
        fn present(&mut self, _s: &CpuSurface, _d: crate::platform::cpu::Rect) -> bool {
            true
        }
    }

    let outdir = PathBuf::from(out);
    let _ = std::fs::create_dir_all(&outdir);
    // 数据目录（exe 所在目录）里的配置 / 划线 / 书签 / 进度文件先快照，测试结束原样写回，不留测试痕迹。
    let snapshot: Vec<(PathBuf, Option<Vec<u8>>)> = {
        let mut v = Vec::new();
        if let Ok(rd) = std::fs::read_dir(crate::settings::data_dir()) {
            for e in rd.flatten() {
                let p = e.path();
                let ok = matches!(
                    p.extension().and_then(|s| s.to_str()),
                    Some("json") | Some("txt")
                );
                if ok {
                    v.push((p.clone(), std::fs::read(&p).ok()));
                }
            }
        }
        v
    };
    // 拖拽 / 多选回归需要书库里至少 2 本书；干净的开发目录（如 target\alt\debug）可能只有 1 本，
    // 临时复制一份测试书补齐夹具，结束时连同配置快照一起还原，不污染书库。
    let fixture_book: Option<PathBuf> = {
        let books_dir = crate::settings::data_dir().join("books");
        if crate::library::Library::scan().entries.len() < 2 {
            let src = PathBuf::from(r"C:\GitHub\sumire-epub-rs\dist\books\混合测试用.epub");
            let dst = books_dir.join("__uitest_fixture.epub");
            if src.exists()
                && std::fs::create_dir_all(&books_dir).is_ok()
                && std::fs::copy(&src, &dst).is_ok()
            {
                Some(dst)
            } else {
                None
            }
        } else {
            None
        }
    };
    let restore = |snapshot: &Vec<(PathBuf, Option<Vec<u8>>)>| {
        if let Some(p) = &fixture_book {
            let _ = std::fs::remove_file(p);
        }
        // 测试期间新建的 txt / json 文件（如 data.txt）也要清掉，避免污染下一次运行。
        let keep: std::collections::HashSet<PathBuf> = snapshot
            .iter()
            .filter(|(_, d)| d.is_some())
            .map(|(p, _)| p.clone())
            .collect();
        if let Ok(rd) = std::fs::read_dir(crate::settings::data_dir()) {
            for e in rd.flatten() {
                let p = e.path();
                let is_cfg = matches!(
                    p.extension().and_then(|s| s.to_str()),
                    Some("json") | Some("txt")
                );
                if is_cfg && !keep.contains(&p) {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
        for (p, data) in snapshot {
            match data {
                Some(b) => {
                    let _ = std::fs::write(p, b);
                }
                None => {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    };
    let (logical_w, logical_h, density) = (412.0f32, 892.0f32, 2.25f32);
    let sw = (logical_w * density) as u32;
    let sh = (logical_h * density) as u32;

    let mut app = App::new();
    app.lib_rx = None;
    app.lib = crate::library::Library::scan();
    app.density = density;
    app.settings.ui_scale = 1.0;
    app.settings.anim = 1;
    app.settings.bright = 1.0;
    app.settings.sys_bright = false;
    app.settings.night_mode = false;
    app.settings.size = 15.0;
    app.settings.zone = 0.15;
    app.settings.swipe_back = true;
    app.settings.font.clear();
    app.settings.toc_collapsed.clear();
    app.settings.toc_w = 264.0;
    app.gfx = Some(Gfx {
        presenter: Box::new(NullP {}),
        surface: CpuSurface::new(sw, sh),
    });
    app.client_px = (sw, sh);
    let base_px = app.settings.size * (96.0 / 72.0);
    let fonts = match crate::render::glyph::load(app.font_db.clone(), base_px, None, None) {
        Some(f) => f,
        None => {
            eprintln!("字体加载失败");
            restore(&snapshot);
            return;
        }
    };
    let renderer = crate::render::Renderer::new(fonts);
    app.prefetcher = Some(crate::render::prefetch::PagePrefetcher::new(
        renderer.fonts.clone(),
        renderer.store.clone(),
    ));
    app.renderer = Some(renderer);

    struct Sim {
        app: App,
        t: f64,
        density: f32,
        outdir: PathBuf,
        pass: u32,
        fail: u32,
    }
    impl Sim {
        fn s(&self) -> f32 {
            self.density * self.app.settings.ui_scale.clamp(0.5, 3.0)
        }
        fn px(&self, x: f32, y: f32) -> (f32, f32) {
            (x * self.s(), y * self.s())
        }
        /// 取逻辑坐标 `(x, y)`（dp）处当前帧像素（RGBA）。
        fn px_at(&self, x: f32, y: f32) -> (u8, u8, u8, u8) {
            let g = self.app.gfx.as_ref().unwrap();
            let (w, h) = g.surface.size();
            let (px, py) = self.px(x, y);
            let xi = (px.round() as usize).min(w as usize - 1);
            let yi = (py.round() as usize).min(h as usize - 1);
            let i = (yi * w as usize + xi) * 4;
            let p = &g.surface.pixels()[i..i + 4];
            (p[0], p[1], p[2], p[3])
        }
        fn frame(&mut self, shot: Option<&str>) {
            self.t += 0.016;
            let app = &mut self.app;
            app.time = self.t;
            app.input.time = self.t;
            let t_prof = if std::env::var_os("SUMIRE_T").is_some() { Some(std::time::Instant::now()) } else { None };
            app.ui_tick(self.t);
            let tick_ms = t_prof.map(|t0| t0.elapsed().as_secs_f64() * 1000.0).unwrap_or(0.0);
            let fonts = app.renderer.as_ref().unwrap().fonts.clone();
            let mut gfx = app.gfx.take().unwrap();
            let mut input = std::mem::take(&mut app.input);
            let us = app.settings.ui_scale.clamp(0.5, 3.0);
            let t_ui = if t_prof.is_some() { Some(std::time::Instant::now()) } else { None };
            {
                let mut ui = crate::ui::Ui::begin(&mut gfx.surface, &fonts, app.density, us, &mut input);
                app.build_ui(&mut ui);
                ui.finish();
            }
            if let Some(t0) = t_prof {
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                let ui_ms = t_ui.map(|t| t.elapsed().as_secs_f64() * 1000.0).unwrap_or(0.0);
                let active = app.turn.is_some() || app.drag_turn.is_some();
                if active || ms > 10.0 {
                    eprintln!(
                        "simframe {ms:.1}ms (tick {tick_ms:.1} ui {ui_ms:.1}) turn={} drag={} release={} fx={:.1}",
                        app.turn.is_some(),
                        app.drag_turn.is_some(),
                        app.drag_turn.as_ref().is_some_and(|d| d.release.is_some()),
                        app.drag_turn.as_ref().map(|d| d.fx).unwrap_or(0.0),
                    );
                }
            }
            app.input = input;
            app.gfx = Some(gfx);
            if let Some(name) = shot {
                let g = self.app.gfx.as_ref().unwrap();
                let (w, h) = g.surface.size();
                let data = g.surface.pixels();
                let mut rgba = Vec::with_capacity(data.len());
                for px in data.chunks_exact(4) {
                    let a = px[3] as u32;
                    let un = |c: u8| -> u8 {
                        if a == 0 {
                            0
                        } else {
                            ((c as u32 * 255 / a).min(255)) as u8
                        }
                    };
                    rgba.push(un(px[0]));
                    rgba.push(un(px[1]));
                    rgba.push(un(px[2]));
                    rgba.push(255);
                }
                if let Some(img) = image::RgbaImage::from_raw(w, h, rgba) {
                    let _ = img.save_with_format(self.outdir.join(name), image::ImageFormat::Png);
                }
            }
            if self.t > 1e9 {
                self.t = 100.0;
            }
        }
        fn idle(&mut self, n: usize) {
            for _ in 0..n {
                self.frame(None);
            }
        }
        fn press(&mut self, x: f32, y: f32) {
            let (px, py) = self.px(x, y);
            self.app.input.press(px, py, self.t);
            self.frame(None);
        }
        fn move_to(&mut self, x: f32, y: f32) {
            let (px, py) = self.px(x, y);
            self.app.input.move_to(px, py);
            self.frame(None);
        }
        fn release(&mut self, x: f32, y: f32) {
            let (px, py) = self.px(x, y);
            self.app.input.release(px, py, self.t);
            self.frame(None);
        }
        fn tap(&mut self, x: f32, y: f32) {
            self.press(x, y);
            self.release(x, y);
        }
        fn right_tap(&mut self, x: f32, y: f32) {
            let (px, py) = self.px(x, y);
            self.app.input.right_press(px, py);
            self.frame(None);
        }
        /// 点阅读页中间区域（翻出/收起底栏）。避开已有划线（点中划线会弹笔记浮窗而不是切底栏）
        /// 和拖选后的选区（第一下只清选区）。
        fn tap_mid(&mut self) {
            let (mut x, mut y) = (206.0f32, 430.0f32);
            let zone = self.app.settings.zone.clamp(0.05, 0.5);
            let (lo, hi) = (412.0 * zone + 24.0, 412.0 * (1.0 - zone) - 24.0);
            if let Some(r) = self.app.reader.as_ref() {
                let hl = self.app.notes.ranges(&self.app.cur_key, r.chapter);
                'outer: for &yy in &[120.0f32, 160.0, 200.0, 250.0, 300.0, 350.0, 430.0, 480.0, 540.0, 600.0, 660.0, 720.0, 780.0] {
                    for &fx in &[0.5f32, 0.3, 0.7, 0.15, 0.85] {
                        let xx = (lo + (hi - lo) * fx).clamp(60.0, 352.0);
                        let blocked = r.hit_at(xx, yy).is_some_and(|off| hl.iter().any(|h| off >= h.0 && off < h.1));
                        if !blocked {
                            x = xx;
                            y = yy;
                            break 'outer;
                        }
                    }
                }
            }
            if self.app.reader.as_ref().is_some_and(|r| r.sel.is_some()) {
                self.tap(x, y);
                self.idle(1);
            }
            self.tap(x, y);
            self.idle(16);
        }
        fn drag_steps(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, steps: usize) {
            self.press(x0, y0);
            for i in 1..=steps {
                let k = i as f32 / steps as f32;
                self.move_to(x0 + (x1 - x0) * k, y0 + (y1 - y0) * k);
            }
        }
        fn check(&mut self, name: &str, ok: bool, detail: &str) {
            if ok {
                self.pass += 1;
                println!("PASS {name} {detail}");
            } else {
                self.fail += 1;
                println!("FAIL {name} {detail}");
            }
        }
        /// 页面上找一处正文文字中心的 UI 坐标（在可见区域、离上下边足够远）。
        fn text_point(&self) -> Option<(f32, f32)> {
            let r = self.app.reader.as_ref()?;
            let z = self.app.settings.ui_scale.clamp(0.5, 3.0);
            let n = r.view.text.len();
            let mut off = 16usize;
            while off + 2 < n {
                let rects = r.layout.rects_for_range(off, off + 2);
                if let Some(rc) = rects.first() {
                    let cx = (rc.0 + rc.2 * 0.5) / z;
                    let cy = ((rc.1 + rc.3 * 0.5) - r.scroll) / z;
                    if cy > 130.0 && cy < self.app.reader.as_ref().map(|r| r.h / r.h * 0.0 + 700.0).unwrap_or(700.0) && cx > 40.0 && cx < 372.0 {
                        return Some((cx, cy));
                    }
                }
                off += 12;
            }
            None
        }
    }

    let mut sim = Sim {
        app,
        t: 100.0,
        density,
        outdir: outdir.clone(),
        pass: 0,
        fail: 0,
    };
    // 测试书的划线 / 书签每次从零开始（也顺带清掉上次测试遗留）
    // 主书架根页面：Home/Esc/返回 第一次提示，2 秒内再按一次才延迟退出
    {
        sim.app.view = crate::app::View::Shelf;
        sim.app.shelf_tab = 0;
        sim.app.shelf_edit = false;
        sim.app.shelf_sel.clear();
        sim.app.quit = false;
        sim.app.quit_at = None;
        sim.app.exit_confirm_until = 0.0;
        sim.idle(2);
        sim.app.input.back = true;
        sim.frame(None);
        sim.idle(1);
        let first_ok = !sim.app.quit && sim.app.quit_at.is_none() && sim.app.exit_confirm_until > sim.app.time;
        sim.check("back_exit_first_prompts", first_ok, &format!("quit={} at={:?} until={:.2} now={:.2}", sim.app.quit, sim.app.quit_at, sim.app.exit_confirm_until, sim.app.time));
        sim.idle(20); // 0.32s > 0.25s 防抖
        sim.app.input.back = true;
        sim.frame(None);
        sim.idle(1);
        let second_ok = sim.app.quit_at.is_some() && !sim.app.quit;
        sim.check("back_exit_second_schedules_quit", second_ok, &format!("quit_at={:?} quit={}", sim.app.quit_at, sim.app.quit));
        sim.idle(12); // 超过 0.12s 延迟
        sim.check("back_exit_delayed_quit", sim.app.quit, &format!("quit={}", sim.app.quit));
        sim.app.quit = false;
        sim.app.quit_at = None;
        sim.app.exit_confirm_until = 0.0;
    }

    sim.app.notes.clear("__uitest__");
    sim.app.marks.clear("__uitest__");
    sim.idle(3);

    // ---------------- 书架：过伸回弹 ----------------
    sim.check("shelf_view", matches!(sim.app.view, crate::app::View::Shelf), "");
    sim.drag_steps(200.0, 240.0, 200.0, 400.0, 10);
    let over_mid = sim.app.shelf_over;
    sim.frame(Some("u00_shelf_pull.png"));
    sim.check("shelf_top_overscroll", over_mid > 2.0, &format!("over={over_mid:.1}"));
    sim.release(200.0, 400.0);
    sim.check("shelf_rebound_anim", sim.app.shelf_over_anim, "");
    sim.idle(30);
    sim.check("shelf_rebound_done", sim.app.shelf_over.abs() < 0.05 && !sim.app.shelf_over_anim, &format!("over={:.2}", sim.app.shelf_over));
    // 底部过伸（书架只有两本，内容不高于屏幕）
    sim.drag_steps(200.0, 640.0, 200.0, 440.0, 10);
    let over_bot = sim.app.shelf_over;
    sim.check("shelf_bottom_overscroll", over_bot < -2.0, &format!("over={over_bot:.1}"));
    sim.release(200.0, 440.0);
    sim.idle(30);
    sim.check("shelf_rebound_done2", sim.app.shelf_over.abs() < 0.05 && !sim.app.shelf_over_anim, &format!("over={:.2}", sim.app.shelf_over));
    sim.check("shelf_drag_kept_view", matches!(sim.app.view, crate::app::View::Shelf), "拖动不应误触打开书");

    // ---------------- 打开测试书 ----------------
    let book_path = book.unwrap_or_else(|| r"C:\GitHub\sumire-epub-rs\dist\books\混合测试用.epub".to_string());
    let op = std::path::Path::new(&book_path);
    let b = match crate::epub::Book::open(op) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("打开测试书失败: {e}");
            restore(&snapshot);
            return;
        }
    };
    {
        let styles = sim.app.renderer.as_mut().unwrap().build_styles(sim.app.settings.size);
        let (w, h) = (sw as f32 / density, sh as f32 / density);
        let mut rd = crate::reader::Reader::new(b, styles, w.max(1.0), h.max(1.0));
        rd.spacing = sim.app.settings.spacing;
        rd.para_gap = sim.app.settings.para_gap;
        rd.pad_x = sim.app.settings.pad_x;
        rd.pad_y = sim.app.settings.pad_y;
        rd.indent = sim.app.settings.indent.round() as usize;
        rd.zone = sim.app.settings.zone;
        rd.load_chapter(0);
        rd.relayout(None);
        rd.snap_to_page();
        for _ in 0..600 {
            if !rd.pages_pending() {
                break;
            }
            let _ = rd.book_page();
        }
        sim.app.cur_key = "__uitest__".to_string();
        sim.app.reader = Some(rd);
        sim.app.reading = true;
        sim.app.canvas_key = None;
        sim.app.canvas = None;
        sim.app.canvas_missing = None;
    }
    sim.idle(6);
    sim.frame(Some("u01_read.png"));

    // ---------------- 点中间调出工具栏 ----------------
    sim.tap_mid();
    sim.check("bars_open_on_tap", sim.app.bars_shown && sim.app.bars_t > 0.99, &format!("bars_t={:.2}", sim.app.bars_t));
    sim.frame(Some("u02_bars.png"));

    // 无标题栏入口：PC 阅读顶栏「置顶」按钮右键切换（不再放在「我的」里）
    {
        let b0 = sim.app.settings.borderless;
        sim.right_tap(412.0 - 75.0, 28.0);
        let on = sim.app.settings.borderless;
        // 无标题栏长按 0.35s 触发拖窗：状态应被消费且取消这次按压缩放/点击
        {
            let (px, py) = sim.px(206.0, 430.0);
            sim.app.input.press(px, py, sim.t);
            sim.app.borderless_hold = Some((sim.t, px, py));
            sim.idle(24);
            sim.check(
                "borderless_longpress_move",
                on && sim.app.borderless_hold.is_none() && !sim.app.input.down,
                &format!("on={on} hold={:?} down={}", sim.app.borderless_hold, sim.app.input.down),
            );
            sim.app.borderless_hold = None;
        }
        sim.right_tap(412.0 - 75.0, 28.0);
        let off = sim.app.settings.borderless;
        sim.check("pin_right_click_borderless", b0 == false && on && !off, &format!("{b0}->{on}->{off}"));
    }

    // ---------------- 点「设置」：面板应保持展开 ----------------
    let bw = (412.0f32 / 3.0f32).min(140.0);
    let x0 = 206.0 - bw * 1.5;
    let btn_y = (892.0 - 140.0) + 64.0 + 38.0;
    let x_toc = x0 + bw * 0.5;
    let x_night = x0 + bw * 1.5;
    let x_set = x0 + bw * 2.5;
    sim.tap(x_set, btn_y);
    sim.idle(20);
    sim.check("panel_stays_open", sim.app.show_panel && sim.app.panel_t > 0.99 && sim.app.bars_shown, &format!("panel={} t={:.2} bars={}", sim.app.show_panel, sim.app.panel_t, sim.app.bars_shown));
    sim.frame(Some("u03_panel.png"));

    // ---------------- 点面板上方页面：收起面板与工具栏 ----------------
    sim.tap_mid();

    sim.idle(8);
    sim.check("panel_closes_on_page_tap", !sim.app.show_panel && !sim.app.bars_shown && sim.app.panel_t < 0.01 && sim.app.bars_t < 0.01, &format!("panel={} bars={}", sim.app.show_panel, sim.app.bars_shown));

    // ---------------- 夜间开关切换 ----------------
    sim.tap_mid();
    let night0 = sim.app.settings.night_mode;
    sim.tap(x_night, btn_y);
    sim.idle(4);
    sim.check("night_toggle", sim.app.settings.night_mode != night0 && sim.app.bars_shown, &format!("night0={night0} now={}", sim.app.settings.night_mode));
    sim.tap(x_night, btn_y);
    sim.idle(4);
    sim.check("night_toggle_back", sim.app.settings.night_mode == night0, "");

    // ---------------- 目录抽屉：打开 / 折叠 / 跳转 / 关闭 ----------------
    if !sim.app.bars_shown {
        sim.tap_mid();
    }
    sim.tap(x_toc, btn_y);
    sim.idle(32);
    sim.check("drawer_opens", sim.app.sidebar && sim.app.sidebar_t > 0.99, &format!("sidebar={} t={:.2}", sim.app.sidebar, sim.app.sidebar_t));
    sim.frame(Some("u04_drawer.png"));
    // 抽屉 1:1（手册 §3）：宽 0.8875W；面板内几何（标题 1~2 行 + 作者行 → Tab 行 → 内容区）
    // 按当前书的标题 / 作者估算：17sp（CJK≈17dp、ASCII≈9dp）、行高 24、Tab 高 55。
    let drawer_geom = |sim: &Sim| -> (f32, f32, f32) {
        let (title, creator) = match sim.app.reader.as_ref() {
            Some(r) => (
                if r.book.title.trim().is_empty() { "未命名".to_string() } else { r.book.title.trim().to_string() },
                r.book.creator.trim().to_string(),
            ),
            None => (String::new(), String::new()),
        };
        let dw = sim.app.drawer_w(412.0, 892.0);
        let max_w = (dw - 34.0).max(40.0);
        let est_w: f32 = title.chars().map(|c| if c.is_ascii() { 9.0 } else { 17.0 }).sum();
        let lines = if title.is_empty() { 0.0 } else { (est_w / max_w).ceil().clamp(1.0, 2.0) };
        let mut y = 22.0 + 24.0 * lines;
        if !creator.is_empty() {
            y += 4.0 + 16.0 + 4.0;
        } else {
            y += 16.0;
        }
        let div_y = y;
        (dw, div_y + 1.0 + 27.5, div_y + 1.0 + 55.0)
    };
    let (dw, _d_tab_y, d_top) = drawer_geom(&sim);
    let d_row = 52.7f32;
    let flat: Vec<(usize, bool, bool, Option<usize>, String)> = {
        fn walk(
            book: &crate::epub::Book,
            nodes: &[crate::epub::TocNode],
            depth: usize,
            collapsed: &std::collections::HashSet<String>,
            out: &mut Vec<(usize, bool, bool, Option<usize>, String)>,
        ) {
            for (i, n) in nodes.iter().enumerate() {
                let idx = book.chapter_by_href(&n.href);
                let title = if n.title.is_empty() { "（无标题）".to_string() } else { n.title.clone() };
                let raw = if n.href.is_empty() { format!("{}#{}#{}", depth, i, title) } else { n.href.clone() };
                let key = format!("{}::{}", book.id, raw);
                let has = !n.children.is_empty();
                let open = has && !collapsed.contains(&key);
                out.push((depth, has, open, idx, key));
                if has && open {
                    walk(book, &n.children, depth + 1, collapsed, out);
                }
            }
        }
        let r = sim.app.reader.as_ref().unwrap();
        let mut v = Vec::new();
        walk(&r.book, &r.book.toc.clone(), 0, &sim.app.settings.toc_collapsed, &mut v);
        v
    };
    let kid_row = flat.iter().position(|r| r.1);
    if let Some(k) = kid_row {
        // 长按标题 / 标记行折叠 / 展开（点击改为跳转条目）
        let tri_y = d_top + k as f32 * d_row + d_row * 0.5;
        let tri_x = dw * 0.5;
        sim.press(tri_x, tri_y);
        sim.idle(30);
        sim.release(tri_x, tri_y);
        sim.idle(4);
        let flat_after = {
            fn count(book: &crate::epub::Book, nodes: &[crate::epub::TocNode], collapsed: &std::collections::HashSet<String>) -> usize {
                let mut n = 0;
                for (i, node) in nodes.iter().enumerate() {
                    n += 1;
                    let title = if node.title.is_empty() { "（无标题）".to_string() } else { node.title.clone() };
                    let raw = if node.href.is_empty() { format!("0#{}#{}", i, title) } else { node.href.clone() };
                    let _ = raw;
                    let has = !node.children.is_empty();
                    if has {
                        let key = format!("{}::{}", book.id, node.href);
                        if !collapsed.contains(&key) {
                            n += count(book, &node.children, collapsed);
                        }
                    }
                }
                n
            }
            let r = sim.app.reader.as_ref().unwrap();
            count(&r.book, &r.book.toc, &sim.app.settings.toc_collapsed)
        };
        let _ = flat_after;
        sim.check("toc_collapse_toggle", !sim.app.settings.toc_collapsed.is_empty(), &format!("collapsed={}", sim.app.settings.toc_collapsed.len()));
        sim.frame(Some("u05_drawer_folded.png"));
        sim.press(tri_x, tri_y);
        sim.idle(30);
        sim.release(tri_x, tri_y);
        sim.idle(4);
        sim.check("toc_collapse_again", sim.app.settings.toc_collapsed.is_empty(), "");
    } else {
        sim.check("toc_has_kids", false, "目录没有带子项的节点");
    }
    // 点目录行跳转（跳过第一行，点第二行）
    let before_ch = sim.app.reader.as_ref().unwrap().chapter;
    let target_ch = flat.iter().skip(1).find_map(|r| r.3);
    sim.tap(dw * 0.5, d_top + d_row + d_row * 0.5);
    sim.idle(4);
    sim.check("toc_row_jump", !sim.app.sidebar && sim.app.reader.as_ref().unwrap().chapter == target_ch.unwrap_or(before_ch), &format!("row_target={:?} now_ch={} sidebar={}", target_ch, sim.app.reader.as_ref().unwrap().chapter, sim.app.sidebar));
    sim.idle(10);
    // 重新打开抽屉，用遮罩关闭
    if !sim.app.bars_shown {
        sim.tap_mid();
    }
    sim.press(x_toc, btn_y);
    sim.release(x_toc, btn_y);
    sim.idle(32);
    sim.check("drawer_reopen", sim.app.sidebar, &format!("sidebar={} bars={}", sim.app.sidebar, sim.app.bars_shown));
    sim.tap(400.0, 300.0);
    sim.idle(32);
    sim.check("drawer_mask_closes", !sim.app.sidebar && sim.app.sidebar_t < 0.01, &format!("sidebar={} t={:.2}", sim.app.sidebar, sim.app.sidebar_t));
    // 抽屉 1:1 跟手拖拽（手册 §3.1）：从抽屉里往左拖过一半 → 松手收起
    if !sim.app.bars_shown {
        sim.tap_mid();
    }
    sim.tap(x_toc, btn_y);
    sim.idle(32);
    sim.drag_steps(300.0, 500.0, 90.0, 500.0, 12);
    sim.check("drawer_drag_follows", sim.app.drawer_dragging && sim.app.sidebar_t < 0.75, &format!("drag={} t={:.2}", sim.app.drawer_dragging, sim.app.sidebar_t));
    sim.release(90.0, 500.0);
    sim.idle(32);
    sim.check("drawer_drag_closes", !sim.app.sidebar && sim.app.sidebar_t < 0.01, &format!("sidebar={} t={:.2}", sim.app.sidebar, sim.app.sidebar_t));
    // 拖得少（< 一半且慢）→ 松手回弹保持打开
    if !sim.app.bars_shown {
        sim.tap_mid();
    }
    sim.tap(x_toc, btn_y);
    sim.idle(32);
    sim.drag_steps(100.0, 600.0, 60.0, 600.0, 30);
    sim.release(60.0, 600.0);
    sim.idle(32);
    sim.check("drawer_drag_snaps_open", sim.app.sidebar && sim.app.sidebar_t > 0.99, &format!("sidebar={} t={:.2}", sim.app.sidebar, sim.app.sidebar_t));
    sim.tap(400.0, 300.0);
    sim.idle(32);

    // ---------------- 目录当前条目高亮（同章多锚点条目） ----------------
    {
        let ch8 = sim.app.reader.as_ref().and_then(|r| r.book.chapter_by_href("Section0009.xhtml"));
        if let Some(ch8) = ch8 {
            if let Some(r) = sim.app.reader.as_mut() {
                r.load_chapter(ch8);
            }
            sim.app.canvas_key = None;
            sim.app.canvas = None;
            sim.app.canvas_missing = None;
            sim.app.toc_active_key = None;
            sim.app.drawer_open(Some(2));
            sim.app.drawer_scroll_to_current = false;
            sim.app.toc_scroll = 0.0;
            sim.idle(32);
            let find_row = |sim: &Sim, key: &str| -> Option<usize> {
                sim.app.toc_flat.iter().position(|r| r.title.contains(key))
            };
            // 再次打开书籍 / 重启恢复：当前标蓝条目的祖先若被折叠，应自动展开到它（其它折叠项保留）。
            if let Some(parent_key) = sim
                .app
                .toc_flat
                .iter()
                .find(|r| r.title == "（无标题）" && r.has_kids)
                .map(|r| r.key.clone())
            {
                let other_key = "keep-other::key".to_string();
                sim.app.settings.toc_collapsed.insert(parent_key.clone());
                sim.app.settings.toc_collapsed.insert(other_key.clone());
                sim.app.expand_toc_to_current();
                let ok = !sim.app.settings.toc_collapsed.contains(&parent_key)
                    && sim.app.settings.toc_collapsed.contains(&other_key);
                sim.check(
                    "toc_open_expands_active_path",
                    ok,
                    &format!("parent={parent_key} collapsed={:?}", sim.app.settings.toc_collapsed),
                );
                sim.app.settings.toc_collapsed.remove(&other_key);
                sim.app.toc_flat_sig = None;
                sim.idle(2);
            } else {
                sim.check("toc_expand_parent_row", false, "目录里没找到带子项的「（无标题）」");
            }
            // 点击「一面板简易综合测试🎵」：无锚点 → 章首页；高亮与顶栏章节标题对齐
            let plain_idx = find_row(&sim, "一面板简易综合测试");
            if let Some(idx) = plain_idx {
                sim.tap(dw * 0.5, d_top + idx as f32 * d_row + d_row * 0.5);
                sim.idle(4);
                let ok = sim.app.reader.as_ref().is_some_and(|r| r.chapter == ch8 && r.page == 0);
                sim.check("toc_plain_jump_to_chapter_start", ok && !sim.app.sidebar, &format!("ch={} page={}", ch8, sim.app.reader.as_ref().map(|r| r.page).unwrap_or(99)));
                sim.app.drawer_open(Some(2));
                sim.app.drawer_scroll_to_current = false;
                sim.app.toc_scroll = 0.0;
                sim.idle(32);
                let active = sim.app.toc_active_index();
                sim.check("toc_active_plain_entry", active == Some(idx), &format!("active={active:?} want={idx}"));
            } else {
                sim.check("toc_plain_row", false, "目录里没找到「一面板简易综合测试」");
            }
            // 点击「gaiji测试」：带锚点 → 锚点标题所在页；高亮仍对齐顶栏（一面板章）
            if let Some(idx) = find_row(&sim, "gaiji测试") {
                sim.tap(dw * 0.5, d_top + idx as f32 * d_row + d_row * 0.5);
                sim.idle(4);
                let want_pg = sim.app.reader.as_mut().map(|r| {
                    let off = r.anchor_offset("sigil_toc_id_2").unwrap_or(0);
                    r.layout.page_of_y(r.layout.offset_y(off), r.h, r.pad_y())
                });
                let now_pg = sim.app.reader.as_ref().map(|r| r.page).unwrap_or(99);
                // 锚点所在页随排版（br 语义 / 行距）变化可能在第 0 页，只校验跳转落点与锚点页一致，
                // 且确实停在 gaiji 所在的那一章，不硬要求锚点必须在第二页。
                let at_ch8 = sim.app.reader.as_ref().is_some_and(|r| r.chapter == ch8);
                sim.check("toc_anchor_jump_page", want_pg == Some(now_pg) && at_ch8, &format!("want={want_pg:?} now={now_pg} ch8={at_ch8}"));
                sim.app.drawer_open(Some(2));
                sim.app.drawer_scroll_to_current = false;
                sim.app.toc_scroll = 0.0;
                sim.idle(32);
                let active = sim.app.toc_active_index();
                sim.check("toc_active_anchor_entry", active == plain_idx, &format!("active={active:?} want={plain_idx:?}"));
            } else {
                sim.check("toc_anchor_row", false, "目录里没找到「gaiji测试」");
            }
            // 点击「emoji🎉✖️🌟」：同章另一条无锚点条目；高亮同样对齐顶栏
            if let Some(idx) = find_row(&sim, "emoji") {
                sim.tap(dw * 0.5, d_top + idx as f32 * d_row + d_row * 0.5);
                sim.idle(4);
                sim.app.drawer_open(Some(2));
                sim.app.drawer_scroll_to_current = false;
                sim.app.toc_scroll = 0.0;
                sim.idle(32);
                let active = sim.app.toc_active_index();
                sim.check("toc_active_duplicate_entry", active == plain_idx, &format!("active={active:?} want={plain_idx:?}"));
            } else {
                sim.check("toc_emoji_row", false, "目录里没找到「emoji」");
            }
            sim.app.drawer_close(0.0);
            sim.app.toc_active_key = None;
            sim.app.toc_flat.clear();
            sim.app.toc_flat_sig = None;
            sim.idle(32);
            // Section0005 两页：第二页有 531 锚点，但顶栏仍是「多余样式标签兼容轻微测试」，
            // 目录高亮应对齐顶栏而不是锚点页。
            if let Some(ch4) = sim.app.reader.as_ref().and_then(|r| r.book.chapter_by_href("Section0005.xhtml")) {
                let pg = sim.app.reader.as_mut().map(|r| {
                    r.load_chapter(ch4);
                    r.anchor_offset("sigil_toc_id_1").map(|off| {
                        let p = r.layout.page_of_y(r.layout.offset_y(off), r.h, r.pad_y());
                        r.goto_page(p);
                        p
                    })
                }).flatten();
                if let Some(pg) = pg {
                    sim.app.canvas_key = None;
                    sim.app.canvas = None;
                    sim.app.canvas_missing = None;
                    sim.app.drawer_open(Some(2));
                    sim.app.drawer_scroll_to_current = false;
                    sim.app.toc_scroll = 0.0;
                    sim.idle(32);
                    let active = sim.app.toc_active_index();
                    let head = sim.app.reader.as_ref().map(|r| r.chapter_title().to_string()).unwrap_or_default();
                    let at = active.and_then(|i| sim.app.toc_flat.get(i)).map(|r| r.title.clone());
                    sim.check(
                        "toc_active_matches_topbar_multi_anchor",
                        at.as_deref() == Some(head.trim()) && head.trim() == "多余样式标签兼容轻微测试",
                        &format!("pg={pg:?} active={at:?} head={head:?}"),
                    );
                    sim.app.drawer_close(0.0);
                    sim.app.toc_active_key = None;
                    sim.app.toc_flat.clear();
                    sim.app.toc_flat_sig = None;
                    sim.idle(32);
                } else {
                    sim.check("toc_anchor_531", false, "Section0005 没找到 sigil_toc_id_1 锚点");
                }
            }
            // 空白目录条目（Section0008）的章节标题应保持为空
            if let Some(ch7) = sim.app.reader.as_ref().and_then(|r| r.book.chapter_by_href("Section0008.xhtml")) {
                let blank = sim.app.reader.as_ref().is_some_and(|r| r.title_at(ch7).is_empty());
                sim.check("toc_blank_chapter_title", blank, &format!("ch7={ch7} title={:?}", sim.app.reader.as_ref().map(|r| r.title_at(ch7).to_string())));
            }
        } else {
            sim.check("toc_chapter_fixture", false, "测试书里没找到 Section0009");
        }
    }

    // 滚动条回归：目录滚动后 2 秒内滚动条点亮（drawer_sb_t 刷新），无活动后渐隐。
    {
        sim.app.drawer_open(Some(2));
        sim.app.drawer_scroll_to_current = false;
        sim.app.toc_scroll = 0.0;
        sim.idle(32);
        let dw = sim.app.drawer_panel_w;
        let body_top = 126.0;
        let t0 = sim.app.drawer_sb_t;
        // 测试书目录不满一屏（content_h=482 < body.h=774）：注入假长目录让滚动条有出现条件
        {
            let base = sim.app.toc_flat.clone();
            let mut flat = base.clone();
            for i in 0..40usize {
                flat.push(crate::app::TocRow {
                    depth: 0,
                    title: format!("测试章节条目{i:02}滚动条验证用"),
                    ch: Some(0),
                    anchor: String::new(),
                    key: format!("uitest_sb_{i}"),
                    uniq: format!("uitest_sb_{i}"),
                    has_kids: false,
                    open: false,
                });
            }
            sim.app.toc_flat = flat.clone();
            sim.app.toc_scroll = 200.0;
            sim.frame(None); // 首帧 draw_toc_list 会重建覆盖注入
            sim.app.toc_flat = flat;
            sim.app.toc_scroll = 200.0;
            sim.frame(None); // 第二帧注入保留：滚动量变化应点亮滚动条
            let t1 = sim.app.drawer_sb_t;
            sim.check(
                "drawer_sb_lights_on_scroll",
                t1 > t0 && (sim.app.time - t1) < 2.0,
                &format!("t {t0:.3}->{t1:.3} elapsed={:.3}", sim.app.time - t1),
            );
            sim.app.toc_flat_sig = None;
        }
        // 拖动列表（手势路径）也要点亮：按住列表中部上下拖
        let t2 = sim.app.drawer_sb_t;
        sim.press(dw * 0.5, body_top + 200.0);
        for k in 1..=4 {
            sim.move_to(dw * 0.5, body_top + 200.0 - k as f32 * 20.0);
        }
        sim.release(dw * 0.5, body_top + 140.0);
        let t3 = sim.app.drawer_sb_t;
        sim.check(
            "drawer_sb_lights_on_drag",
            t3 >= t2,
            &format!("t {t2:.3}->{t3:.3}"),
        );
        // 静止 3 秒（无滚动 / 指针不动）：drawer_sb_t 不再续期 → 0.5+0.2 秒后自动隐藏
        let t_hold = sim.app.drawer_sb_t;
        sim.idle(180);
        let t_after = sim.app.drawer_sb_t;
        sim.check(
            "drawer_sb_auto_hides",
            (t_after - t_hold).abs() < 0.001 && sim.app.time - t_after > 0.7,
            &format!("t {t_hold:.3}->{t_after:.3} elapsed={:.3}", sim.app.time - t_after),
        );
        sim.app.drawer_close(0.0);
        sim.idle(32);
    }

    // 回到第 0 章第 0 页，准备进度条 / 笔记测试
    {
        let r = sim.app.reader.as_mut().unwrap();
        r.load_chapter(0);
        r.relayout(None);
        r.snap_to_page();
        sim.app.canvas_key = None;
        sim.app.canvas = None;
        sim.app.canvas_missing = None;
    }
    sim.idle(3);

    // ---------------- 进度条拖动 ----------------
    if !sim.app.bars_shown {
        sim.tap_mid();
    }
    sim.check("bars_open_for_seek", sim.app.bars_shown, "");
    let before = {
        let r = sim.app.reader.as_ref().unwrap();
        (r.chapter, r.page, r.scroll)
    };
    let cy = 892.0 - 140.0 + 32.0;
    sim.drag_steps(70.0, cy, 210.0, cy, 10);
    let dragging = sim.app.seek_drag.is_some();
    sim.frame(Some("u06_seek_drag.png"));
    sim.check("seek_dragging", dragging, &format!("seek_drag={:?}", sim.app.seek_drag));
    sim.release(210.0, cy);
    sim.idle(3);
    sim.check("seek_jump_after_release", sim.app.seek_from.is_some() && sim.app.seek_drag.is_none(), &format!("seek_from={:?}", sim.app.seek_from.map(|(c, p, _)| (c, p))));
    let after = {
        let r = sim.app.reader.as_ref().unwrap();
        (r.chapter, r.page, r.scroll)
    };
    sim.idle(2);
    sim.frame(Some("u07_seek_after.png"));
    sim.check("seek_moved_page", after != before, &format!("before={before:?} after={after:?}"));
    sim.check("seek_popup_visible", sim.app.seek_from.is_some(), "");
    // 浮窗 5 秒后自动消失（不驱动重绘，只在到期时唤醒一帧）：3.2s 时仍在，5.3s 时已消失
    sim.idle(200);
    sim.check("seek_popup_still_visible_at_3s", sim.app.seek_from.is_some(), "");
    sim.idle(140);
    sim.check("seek_popup_expires", sim.app.seek_from.is_none(), "");

    // ---------------- 面板三页 / 步进器 / 自定义排版 ----------------
    if !sim.app.bars_shown {
        sim.tap_mid();
    }
    sim.tap(x_set, btn_y);
    sim.idle(20);
    sim.check("panel_open_again", sim.app.show_panel && sim.app.panel_t > 0.99, "");
    let tabs_y = 892.0 - 292.0 + 240.0 + 26.0;
    let tab_w = (412.0 - 32.0) / 3.0;
    let tx = 16.0 + tab_w * 0.5;
    // 亮度条（第 1 页）：三行布局，滑条上方百分比，左右各一个 − / +（±10%，最大 100%）
    sim.tap(tx, tabs_y);
    sim.idle(30);
    sim.check("panel_tab_bright", sim.app.panel_page == 0, &format!("page={}", sim.app.panel_page));
    {
        let b0 = sim.app.settings.bright;
        let cy0 = 892.0 - 292.0 + 42.0 + 26.0; // 三行均分后第一行中心
        sim.app.settings.sys_bright = false;
        sim.idle(1);
        sim.press(170.0, cy0);
        sim.move_to(260.0, cy0);
        sim.release(260.0, cy0);
        sim.idle(2);
        sim.check("bright_slider_still_works", (sim.app.settings.bright - b0).abs() > 0.05, &format!("bright {b0:.2} -> {:.2}", sim.app.settings.bright));
        // 左右 − / + 按钮：步进 10%，上限 100%
        sim.app.settings.bright = 0.50;
        sim.app.settings.sys_bright = false;
        sim.idle(1);
        sim.tap(132.0, cy0);
        sim.idle(1);
        sim.check("bright_minus_10", (sim.app.settings.bright - 0.40).abs() < 0.001, &format!("bright={:.2}", sim.app.settings.bright));
        sim.tap(374.0, cy0);
        sim.idle(1);
        sim.check("bright_plus_10", (sim.app.settings.bright - 0.50).abs() < 0.001, &format!("bright={:.2}", sim.app.settings.bright));
        // 连点 + 四次：数值即时累加，且只标脏延迟落盘，不在每次点击里同步写 settings 文件
        sim.app.settings.bright = 0.30;
        sim.app.settings_dirty_at = None;
        sim.idle(1);
        for _ in 0..4 {
            sim.tap(374.0, cy0);
        }
        sim.check(
            "bright_rapid_plus_and_deferred_save",
            (sim.app.settings.bright - 0.70).abs() < 0.001 && sim.app.settings_dirty_at.is_some(),
            &format!("bright={:.2} dirty={}", sim.app.settings.bright, sim.app.settings_dirty_at.is_some()),
        );
        sim.app.settings.bright = 0.95;
        sim.idle(1);
        sim.tap(374.0, cy0);
        sim.idle(1);
        sim.check("bright_plus_clamps_100", (sim.app.settings.bright - 1.0).abs() < 0.001, &format!("bright={:.2}", sim.app.settings.bright));
        sim.frame(Some("u08a_panel_bright_pct.png"));
        sim.app.settings.bright = b0;
        sim.app.settings.save();
        sim.idle(1);
    }
    sim.tap(tx + tab_w, tabs_y);
    sim.idle(4);
    sim.check("panel_tab_font", sim.app.panel_page == 1, &format!("page={}", sim.app.panel_page));
    sim.frame(Some("u08_panel_font.png"));
    // 字体下拉窗：点字体行展开，选列表里第一个字体族，再点开复原为「自动」
    {
        let y_bot = 892.0 - 292.0;
        let fr_cx = 388.0 - 88.0;
        let fr_cy = y_bot + 16.0 + 52.0 + 8.0 + 18.0;
        sim.tap(fr_cx, fr_cy);
        sim.idle(3);
        sim.check("font_pick_open", sim.app.font_pick_open, "");
        let n = sim.app.fonts_list.len() + 1;
        let fr_y = y_bot + 16.0 + 52.0 + 8.0;
        let visible = ((fr_y - 16.0) / 44.0).floor().max(1.0) as usize;
        let show = n.min(visible.max(1).min(8));
        let pop_h = show as f32 * 44.0 + 8.0;
        let pop_y = (fr_y - 6.0 - pop_h).clamp(8.0, (892.0 - pop_h - 8.0).max(8.0));
        let idx = if n > 1 { 1 } else { 0 };
        let row_cy = pop_y + 4.0 + idx as f32 * 44.0 + 22.0;
        let want = if idx == 0 { String::new() } else { sim.app.fonts_list[0].clone() };
        sim.tap(fr_cx, row_cy);
        sim.idle(3);
        sim.check(
            "font_pick_select",
            !sim.app.font_pick_open && sim.app.settings.font == want,
            &format!("open={} font={:?} want={:?}", sim.app.font_pick_open, sim.app.settings.font, want),
        );
        // 复原为「自动」，不影响后续用例
        sim.app.settings.font.clear();
        sim.app.reload_fonts();
        sim.app.mark_read_style(sim.app.time);
    }
    let size0 = sim.app.settings.size;
    // 字号 +
    sim.tap(388.0 - 20.0, 892.0 - 292.0 + 16.0 + 26.0);
    sim.idle(12);
    sim.check("font_size_plus", sim.app.settings.size == size0 + 1.0, &format!("size {size0} -> {}", sim.app.settings.size));
    // 自定义 -> 子面板
    sim.tap(358.0, 892.0 - 292.0 + 16.0 + 104.0 + 26.0);
    sim.idle(4);
    sim.check("typo_edit_open", sim.app.typo_edit, "");
    sim.frame(Some("u09_typo_custom.png"));
    // 行距 +（子面板第一行 stepper 加号）：有两位小数 → 每次精确 +0.01
    let sp0 = sim.app.settings.spacing;
    sim.tap(388.0 - 20.0, 892.0 - 292.0 + 6.0 + 25.0);
    sim.idle(4);
    sim.check(
        "typo_spacing_plus",
        (sim.app.settings.spacing - (sp0 + 0.01)).abs() < 0.0011,
        &format!("spacing {sp0} -> {}", sim.app.settings.spacing),
    );
    // 每行中间的滑条可拖动粗调（拖动后仍按 0.01 吸附）
    let sp1 = sim.app.settings.spacing;
    sim.drag_steps(130.0, 892.0 - 292.0 + 6.0 + 25.0, 210.0, 892.0 - 292.0 + 6.0 + 25.0, 8);
    sim.release(210.0, 892.0 - 292.0 + 6.0 + 25.0);
    sim.idle(3);
    let sp2 = sim.app.settings.spacing;
    sim.check(
        "typo_spacing_slider",
        sp2 > sp1 + 0.15 && ((sp2 * 100.0).round() - sp2 * 100.0).abs() < 0.011,
        &format!("spacing {sp1} -> {sp2}"),
    );
    // 上下边距 / 左右边距位置交换：第 4 行是上下边距、第 5 行是左右边距；整数每次 ±1
    let py0 = sim.app.settings.pad_y;
    let y4 = 892.0 - 292.0 + 6.0 + 25.0 + 50.0 * 3.0;
    sim.tap(388.0 - 20.0, y4);
    sim.idle(3);
    sim.check(
        "typo_pad_y_plus_one",
        (sim.app.settings.pad_y - (py0 + 1.0)).abs() < 0.001,
        &format!("pad_y {py0} -> {}", sim.app.settings.pad_y),
    );
    let px0 = sim.app.settings.pad_x;
    let y5 = y4 + 50.0;
    sim.tap(388.0 - 20.0, y5);
    sim.idle(3);
    sim.check(
        "typo_pad_x_plus_one",
        (sim.app.settings.pad_x - (px0 + 1.0)).abs() < 0.001,
        &format!("pad_x {px0} -> {}", sim.app.settings.pad_x),
    );
    // 返回字号排版
    sim.tap(206.0, tabs_y);
    sim.idle(4);
    sim.check("typo_edit_back", !sim.app.typo_edit, "");
    // 翻页操作页
    sim.tap(tx + tab_w * 2.0, tabs_y);
    sim.idle(4);
    sim.check("panel_tab_turn", sim.app.panel_page == 2, &format!("page={}", sim.app.panel_page));
    sim.frame(Some("u10_panel_turn.png"));
    // 设置面板横向拖动切页：第 3 页内容区空白处往右拖 → 回到第 2 页；再往左拖 → 回到第 3 页
    let y_bot = 892.0 - 292.0;
    let drag_y3 = y_bot + 234.0;
    // 轻微拖动（35dp）就切页：阈值已调小到 6% 面板宽（约 25dp）
    sim.press(120.0, drag_y3);
    sim.move_to(155.0, drag_y3);
    sim.release(155.0, drag_y3);
    sim.idle(24);
    sim.check("panel_light_drag_prev", sim.app.panel_page == 1, &format!("page={}", sim.app.panel_page));
    sim.press(330.0, y_bot + 8.0);
    sim.move_to(295.0, y_bot + 8.0);
    sim.release(295.0, y_bot + 8.0);
    sim.idle(24);
    sim.check("panel_light_drag_next", sim.app.panel_page == 2, &format!("page={}", sim.app.panel_page));
    sim.press(120.0, drag_y3);
    for i in 1..=4 {
        sim.move_to(120.0 + i as f32 * 45.0, drag_y3);
    }
    sim.frame(Some("u10_panel_drag_mid.png"));
    sim.move_to(330.0, drag_y3);
    sim.release(330.0, drag_y3);
    sim.idle(24);
    sim.check("panel_drag_prev_page", sim.app.panel_page == 1, &format!("page={}", sim.app.panel_page));
    let drag_y1 = y_bot + 8.0;
    sim.drag_steps(330.0, drag_y1, 110.0, drag_y1, 10);
    sim.release(110.0, drag_y1);
    sim.idle(24);
    sim.check("panel_drag_next_page", sim.app.panel_page == 2, &format!("page={}", sim.app.panel_page));
    // 点「无动作」32
    sim.tap(357.0, 892.0 - 292.0 + 16.0 + 26.0);
    sim.idle(4);
    sim.check("turn_anim_none", sim.app.settings.anim == 2, &format!("anim={}", sim.app.settings.anim));
    // 点页面关闭
    sim.tap_mid();

    sim.idle(8);
    sim.check("panel_closed_after_tests", !sim.app.show_panel && !sim.app.bars_shown, "");

    // ---------------- 点按翻页（无动作模式） ----------------
    {
        let r = sim.app.reader.as_mut().unwrap();
        r.load_chapter(0);
        r.relayout(None);
        r.snap_to_page();
        sim.app.canvas_key = None;
        sim.app.canvas = None;
        sim.app.canvas_missing = None;
    }
    sim.idle(3);
    let p_before = sim.app.reader.as_ref().unwrap().scroll;
    sim.tap(360.0, 430.0);
    sim.idle(4);
    let p_after = sim.app.reader.as_ref().unwrap().scroll;
    sim.check("tap_turn_page", (p_after - p_before).abs() > 1.0 || sim.app.reader.as_ref().unwrap().chapter == 1, &format!("scroll {p_before:.0} -> {p_after:.0}"));
    sim.app.settings.anim = 1;

    // ---------------- 长按 → 划线笔记浮窗 → 输入 → 点窗外保存 → 点划线再编辑 → 删除划线 ----------------
    {
        let r = sim.app.reader.as_mut().unwrap();
        r.load_chapter(0);
        r.relayout(None);
        r.snap_to_page();
        sim.app.canvas_key = None;
        sim.app.canvas = None;
        sim.app.canvas_missing = None;
    }
    sim.idle(4);
    let tp = sim.text_point();
    sim.check("text_point_found", tp.is_some(), &format!("point={tp:?}"));
    if let Some((tx_, ty_)) = tp {
        sim.press(tx_, ty_);
        sim.idle(32); // 0.51s > 0.40s 长按阈值
        sim.check("longpress_note_window", sim.app.note_edit.is_some(), &format!("note_edit={}", sim.app.note_edit.is_some()));
        sim.frame(Some("u11_note_window.png"));
        sim.release(tx_, ty_);
        sim.idle(2);
        sim.check(
            "note_default_inactive",
            sim.app.note_edit.as_ref().is_some_and(|n| !n.active),
            &format!("active={:?}", sim.app.note_edit.as_ref().map(|n| n.active)),
        );
        // 新选区默认只选中内容：没点样式前点外面只取消选中，不保存划线/笔记。
        sim.tap(206.0, 60.0);
        sim.idle(3);
        sim.check(
            "note_inactive_outside_cancels",
            sim.app.note_edit.is_none()
                && sim.app.notes.list(&sim.app.cur_key).is_empty()
                && sim.app.reader.as_ref().is_some_and(|r| r.sel.is_none()),
            &format!("note={} notes={}", sim.app.note_edit.is_some(), sim.app.notes.list(&sim.app.cur_key).len()),
        );
        // 重新长按打开，继续测激活/预览/输入/提交。
        sim.press(tx_, ty_);
        sim.idle(32);
        sim.check("longpress_note_window_reopen", sim.app.note_edit.is_some(), &format!("note_edit={}", sim.app.note_edit.is_some()));
        sim.release(tx_, ty_);
        sim.idle(2);
        if sim.app.note_edit.is_some() {
            // 弹窗锚定选区：靠近长按的那段文字（上下 12dp 内、水平居中选区），且可拖标题栏移动
            if let Some(wr0) = sim.app.note_rect {
                let anchored = (wr0.x + wr0.w * 0.5 - tx_).abs() < 120.0 && (wr0.y - ty_).abs() < 260.0;
                sim.check("note_window_anchored_to_selection", anchored, &format!("win=({:.0},{:.0}) touch=({tx_:.0},{ty_:.0})", wr0.x, wr0.y));
                // 未点样式前点颜色：只记住颜色，不激活、不重算预览画布。
                let cache0 = sim.app.page_cache.len();
                let k0 = sim.app.canvas_key;
                sim.tap(wr0.right() - 16.0 - 26.0, wr0.y + 132.0);
                sim.idle(2);
                let ne_c = sim.app.note_edit.as_ref().map(|n| n.color);
                let active_after_color = sim.app.note_edit.as_ref().map(|n| n.active);
                let k1 = sim.app.canvas_key;
                sim.check(
                    "note_color_inactive_no_preview",
                    ne_c == Some([0x42, 0xA9, 0xF1]) && active_after_color == Some(false) && k1 == k0,
                    &format!("color={ne_c:?} active={active_after_color:?} key {k0:?}->{k1:?}"),
                );
                // 点样式才激活成划线并即时出现预览（并走临时画布，不污染页缓存）。
                let seg_x = wr0.right() - 12.0 - 150.0;
                sim.tap(seg_x + 75.0, wr0.y + 162.0);
                sim.idle(2);
                let ne_s = sim.app.note_edit.as_ref().map(|n| n.style);
                let active_after_style = sim.app.note_edit.as_ref().map(|n| n.active);
                let k2 = sim.app.canvas_key;
                sim.check(
                    "note_style_preview",
                    ne_s == Some(1)
                        && active_after_style == Some(true)
                        && k2.is_some()
                        && k2 != k1
                        && sim.app.canvas_transient,
                    &format!("style={ne_s:?} active={active_after_style:?} key {k1:?}->{k2:?} transient={}", sim.app.canvas_transient),
                );
                sim.check(
                    "note_preview_no_cache_pollution",
                    sim.app.page_cache.len() <= cache0,
                    &format!("cache {} -> {}", cache0, sim.app.page_cache.len()),
                );
                let (gx, gy) = (wr0.x + 110.0, wr0.y + 18.0);
                sim.press(gx, gy);
                for i in 1..=6 {
                    let k = i as f32 / 6.0;
                    sim.move_to(gx - 30.0 * k, (gy - 70.0 * k).max(10.0));
                }
                sim.frame(Some("u11b_note_dragged.png"));
                sim.release(gx - 30.0, (gy - 70.0).max(10.0));
                sim.idle(2);
                let moved = sim.app.note_win.zip(sim.app.note_rect).map(|(_nw, wr1)| (wr1.x - wr0.x).abs() > 12.0 || (wr1.y - wr0.y).abs() > 40.0).unwrap_or(false);
                sim.check("note_window_draggable", moved && sim.app.note_edit.is_some(), &format!("win={:?} rect={:?}", sim.app.note_win, sim.app.note_rect));
            }
            if let Some(wr) = sim.app.note_rect {
                sim.tap(wr.x + 143.0, wr.y + 75.0);
                sim.idle(2);
            }
            sim.app.input.push_text("测试笔记");
            sim.frame(None);
            sim.frame(None);
            let has_txt = sim.app.note_edit.as_ref().map(|n| n.text.buf.contains("测试笔记")).unwrap_or(false);
            sim.check("note_text_input", has_txt, "");
            sim.frame(Some("u12_note_typed.png"));
            // 点浮窗外（页面顶部空白处）→ 自动保存
            sim.tap(206.0, 60.0);
            sim.idle(3);
            let notes_n = sim.app.notes.list(&sim.app.cur_key).len();
            sim.check("note_commit_outside", sim.app.note_edit.is_none() && notes_n == 1, &format!("notes={notes_n}"));
        } else {
            sim.release(tx_, ty_);
        }
    }
    // 点已有划线 → 打开浮窗 → 点「删除划线」
    let hl = sim.app.notes.list(&sim.app.cur_key).first().cloned();
    if let Some(h) = hl {
            // 回归：同段内已有划线时，再打开一个「未激活」的新选区（seed 指向旧线、carried=false），
            // 不能把旧划线从画面里抹掉。取 y 与浮窗错开的一段下划线采样像素。
            let reg_point = {
                let r = sim.app.reader.as_ref().unwrap();
                let z = sim.app.settings.ui_scale.clamp(0.5, 3.0);
                let mut found = None;
                'reg: for rc in r.layout.underline_rects_for_range(h.start, h.end) {
                    let cy = (rc.1 + rc.3 - 1.0 - r.scroll) / z;
                    let cx = (rc.0 + rc.2 * 0.35) / z;
                    if cx > 40.0 && cx < 372.0 && cy > 250.0 && cy < 640.0 {
                        found = Some((cx, cy));
                        break 'reg;
                    }
                }
                found
            };
            if let Some((rx, ry)) = reg_point {
                let p0 = sim.px_at(rx, ry);
                let ch = sim.app.reader.as_ref().map(|r| r.chapter).unwrap_or(0);
                sim.app.note_edit = Some(crate::app::NoteEdit {
                    ch,
                    a: h.start,
                    b: h.end,
                    seed: Some((h.start, h.end)),
                    text: crate::ui::Edit::default(),
                    color: h.color,
                    style: h.style,
                    scroll: 0.0,
                    carried: false,
                    active: false,
                });
                sim.app.note_win = Some((4.0, if ry < 450.0 { 660.0 } else { 4.0 }));
                sim.app.canvas_key = None;
                sim.idle(2);
                let p1 = sim.px_at(rx, ry);
                sim.check(
                    "inactive_selection_keeps_existing_highlight",
                    p1 == p0,
                    &format!("at=({rx:.0},{ry:.0}) before={p0:?} after={p1:?}"),
                );
                sim.app.note_edit = None;
                sim.app.note_win = None;
                sim.app.canvas_key = None;
                sim.idle(2);
            }
            let point = {
            let r = sim.app.reader.as_ref().unwrap();
            let off = (h.start + h.end) / 2;
            let rects = r.layout.rects_for_range(h.start, h.end);
            let z = sim.app.settings.ui_scale.clamp(0.5, 3.0);
            let mut found = None;
            // 划线点击以线条为中心（上下 16px、左右 8px）：取画出来那条线中点偏左处点按
            // （尾端是笔记小标记，避开）。rects_for_range 返回 (x, y, w, h)，排版坐标。
            let _ = rects;
            'outer: for rc in r.layout.underline_rects_for_range(h.start, h.end) {
                let cy = (rc.1 + rc.3 - 1.0 - r.scroll) / z;
                let cx = (rc.0 + rc.2 * 0.35) / z;
                if cx > 40.0 && cx < 372.0 && cy > 80.0 && cy < 780.0 {
                    found = Some((cx, cy));
                    break 'outer;
                }
            }
            let _ = off;
            found
        };
        if let Some((hx, hy)) = point {
            sim.tap(hx, hy);
            sim.idle(4);
            sim.check("tap_highlight_opens_editor", sim.app.note_edit.is_some(), &format!("note_edit={}", sim.app.note_edit.is_some()));
            sim.frame(Some("u13_note_edit.png"));
            if let Some(wr) = sim.app.note_rect {
                // 「删除划线」按钮：win.x+12+66 起宽 84
                sim.tap(wr.x + 12.0 + 66.0 + 42.0, wr.y + 190.0 + 16.0);
                sim.idle(3);
                let left = sim.app.notes.list(&sim.app.cur_key).len();
                sim.check("note_delete_button", left == 0 && sim.app.note_edit.is_none(), &format!("notes_left={left}"));
            } else {
                sim.check("note_window_rect", false, "note_rect 未记录");
            }
        } else {
            sim.check("highlight_point_visible", false, "划线不在当前可视页");
        }
    }

    // ---------------- 选区手柄：非第 0 页（scroll>0）也必须能按中并拖动 ----------------
    {
        let prep = {
            if let Some(r) = sim.app.reader.as_mut() {
                r.load_chapter(0);
                r.relayout(None);
                if r.page_count() > 1 {
                    r.goto_page(1);
                    true
                } else {
                    r.goto_page(0);
                    false
                }
            } else {
                false
            }
        };
        sim.app.canvas_key = None;
        sim.app.canvas = None;
        sim.app.canvas_missing = None;
        sim.idle(3);
        if prep {
            if let Some((tx_, ty_)) = sim.text_point() {
                sim.press(tx_, ty_);
                sim.idle(32);
                sim.release(tx_, ty_);
                sim.idle(2);
                let hp = sim.app.reader.as_ref().and_then(|r| {
                    let scroll = r.scroll;
                    let z = sim.app.settings.ui_scale.clamp(0.5, 3.0);
                    r.handle_points().map(|((x0, y0), (x1, y1))| {
                        ((x0 / z, (y0 - scroll) / z), (x1 / z, (y1 - scroll) / z))
                    })
                    .map(|(a, b)| (a, b, z))
                });
                let sel0 = sim.app.reader.as_ref().and_then(|r| r.sel);
                if let Some((_h0, (hx1, hy1), _z)) = hp {
                    sim.press(hx1, hy1);
                    sim.move_to((hx1 - 30.0).max(12.0), hy1);
                    sim.idle(1);
                    let grabbed = sim.app.sel_handle == Some(1);
                    let sel1 = sim.app.reader.as_ref().and_then(|r| r.sel);
                    sim.release((hx1 - 30.0).max(12.0), hy1);
                    sim.idle(2);
                    sim.check(
                        "sel_handle_scrolled_page",
                        grabbed && sel1.is_some() && sel1 != sel0,
                        &format!("grabbed={grabbed} sel {sel0:?} -> {sel1:?}"),
                    );
                } else {
                    sim.check("sel_handle_scrolled_page", false, "长按后没有手柄");
                }
                // 清理选区/笔记浮窗，避免影响后续用例的计数
                sim.app.note_edit = None;
                sim.app.sel_handle = None;
                sim.app.sel_fixed = None;
                sim.app.press = None;
                if let Some(r) = sim.app.reader.as_mut() {
                    r.sel = None;
                    r.press = None;
                    r.anchor = None;
                    r.load_chapter(0);
                    r.relayout(None);
                    r.goto_page(0);
                    r.snap_to_page();
                }
                sim.app.canvas_key = None;
                sim.app.canvas = None;
                sim.app.canvas_missing = None;
                sim.idle(3);
            }
        }
    }

    // ---------------- 链接点击跳转 + 章节页码浮窗（5 秒后自动消失） ----------------
    {
        let z = sim.app.settings.ui_scale.clamp(0.5, 3.0);
        let mut found: Option<(usize, usize, f32, f32)> = None;
        if let Some(r) = sim.app.reader.as_mut() {
            for ch in 0..r.book.chapters.len() {
                if !r.load_chapter(ch) {
                    continue;
                }
                r.relayout(None);
                let mut hit_link: Option<(usize, usize, f32, f32)> = None;
                let links: Vec<(usize, usize, String)> = r.view.links.clone();
                for (li, (a, b, href)) in links.iter().enumerate() {
                    // 只取「跳到另一章」的链接（同章无锚点/锚点就在本页的情况看不出跳转）
                    let path = href.split('#').next().unwrap_or("");
                    if path.is_empty() {
                        continue;
                    }
                    match r.book.chapter_by_href(path) {
                        Some(tch) if tch != ch => {}
                        _ => continue,
                    }
                    let rects = r.layout.rects_for_range(*a, *b);
                    let Some(&(rx, ry, rw, rh)) = rects.first() else { continue };
                    let tops = r.page_tops();
                    let mut pg = 0usize;
                    for (pi, &top) in tops.iter().enumerate() {
                        if top <= ry + 1.0 {
                            pg = pi;
                        }
                    }
                    r.goto_page(pg);
                    let ux = (rx + rw * 0.5) / z;
                    let uy = (ry + rh * 0.5 - r.scroll) / z;
                    if ux > 12.0 && ux < 400.0 && uy > 80.0 && uy < 800.0 {
                        hit_link = Some((ch, li, ux, uy));
                        break;
                    }
                }
                if let Some(h) = hit_link {
                    found = Some(h);
                    break;
                }
            }
        }
        if found.is_none() {
            // 测试书正文里只有弹注、没有普通超链接：给第 0 章前两个字符挂一条同书章节链接，
            // 走真实的「点链接 → chapter_by_href → load_chapter_at → 浮窗」交互路径。
            if let Some(r) = sim.app.reader.as_mut() {
                if r.book.chapters.len() > 1 && r.load_chapter(0) {
                    let target = r.book.chapters[1].href.clone();
                    r.relayout(None);
                    r.snap_to_page();
                    if let Some(line) = r.layout.lines.iter().find(|l| l.end > l.start + 2 && l.start >= 4) {
                        let (a, b) = (line.start, line.start + 2);
                        r.view.links.push((a, b, target));
                        let li = r.view.links.len() - 1;
                        if let Some(&(rx, ry, rw, rh)) = r.layout.rects_for_range(a, b).first() {
                            let ux = (rx + rw * 0.5) / z;
                            let uy = (ry + rh * 0.5 - r.scroll) / z;
                            if ux > 12.0 && ux < 400.0 && uy > 80.0 && uy < 800.0 {
                                found = Some((0, li, ux, uy));
                            }
                        }
                    }
                }
            }
        }
        if let Some((_ch, li, lx, ly)) = found {
            let before = {
                let r = sim.app.reader.as_ref().unwrap();
                (r.chapter, r.page, r.scroll)
            };
            if sim.app.bars_shown {
                sim.tap_mid();
                sim.idle(4);
            }
            sim.frame(Some("u25_link_page.png"));
            sim.tap(lx, ly);
            sim.idle(4);
            let after = {
                let r = sim.app.reader.as_ref().unwrap();
                (r.chapter, r.page, r.scroll)
            };
            let jumped = after.0 != before.0 || after.1 != before.1 || (after.2 - before.2).abs() > 1.0;
            sim.check(
                "link_tap_jumps",
                jumped && sim.app.seek_from.is_some(),
                &format!("li={li} from={before:?} to={after:?} seek_from={:?}", sim.app.seek_from.map(|(c, p, _)| (c, p))),
            );
            sim.frame(Some("u25b_link_seek_popup.png"));
            sim.idle(200);
            sim.check("link_seek_popup_visible_3s", sim.app.seek_from.is_some(), "");
            sim.idle(140);
            sim.check("link_seek_popup_expires_5s", sim.app.seek_from.is_none(), "");
            // 还原：重新载入第 0 章（清掉临时挂的链接）
            if let Some(r) = sim.app.reader.as_mut() {
                r.load_chapter(0);
                r.relayout(None);
                r.snap_to_page();
            }
            sim.app.canvas_key = None;
            sim.app.canvas = None;
            sim.app.canvas_missing = None;
            sim.idle(2);
        } else {
            sim.check("link_fixture", false, "测试书里没找到同章锚点链接");
        }
    }

    // ---------------- 弹注锚点点击 -> 注释浮窗 ----------------
    {
        let z = sim.app.settings.ui_scale.clamp(0.5, 3.0);
        let mut hit_note: Option<(usize, usize, f32, f32)> = None;
        if let Some(r) = sim.app.reader.as_mut() {
            for ch in 0..r.book.chapters.len() {
                if !r.load_chapter(ch) {
                    continue;
                }
                r.relayout(None);
                let noterefs: Vec<(usize, usize, String)> = r.view.noterefs.clone();
                for (ni, (a, b, _)) in noterefs.iter().enumerate() {
                    let Some(&(rx, ry, rw, rh)) = r.layout.rects_for_range(*a, *b).first() else {
                        continue;
                    };
                    let mut pg = 0usize;
                    for (pi, &top) in r.page_tops().iter().enumerate() {
                        if top <= ry + 1.0 {
                            pg = pi;
                        }
                    }
                    r.goto_page(pg);
                    let ux = (rx + rw * 0.5) / z;
                    let uy = (ry + rh * 0.5 - r.scroll) / z;
                    if ux > 12.0 && ux < 400.0 && uy > 80.0 && uy < 800.0 {
                        hit_note = Some((ch, ni, ux, uy));
                        break;
                    }
                }
                if hit_note.is_some() {
                    break;
                }
            }
        }
        if let Some((ch, ni, ux, uy)) = hit_note {
            sim.app.bars_shown = false;
            sim.app.canvas_key = None;
            sim.app.canvas = None;
            sim.app.canvas_missing = None;
            sim.idle(2);
            sim.tap(ux, uy);
            sim.idle(3);
            sim.check(
                "aside_popup_opened",
                sim.app.aside.is_some(),
                &format!("ch={ch} ni={ni} aside={:?}", sim.app.aside.as_ref().map(|(t, _, _)| t)),
            );
            sim.frame(Some("u25c_aside_popup.png"));
            sim.tap(206.0, 430.0);
            sim.idle(3);
            sim.check("aside_popup_closed", sim.app.aside.is_none(), "");
            sim.app.canvas_key = None;
            sim.app.canvas = None;
            sim.app.canvas_missing = None;
            sim.idle(2);
        } else {
            sim.check("aside_fixture", false, "测试书里没找到弹注锚点");
        }
    }

    // ---------------- 下拉加书签 ----------------
    if sim.app.note_edit.is_some() {
        sim.app.commit_note();
        sim.idle(2);
    }
    if sim.app.bars_shown || sim.app.show_panel {
        sim.tap_mid();

        sim.idle(8);
    }
    let marks0 = sim.app.marks.list(&sim.app.cur_key).len();
    sim.press(206.0, 300.0);
    sim.move_to(206.0, 310.0);
    sim.move_to(206.0, 320.0);
    sim.move_to(206.0, 380.0);
    let dd = sim.app.drag_down;
    sim.check("pull_down_indicator", dd.is_some(), &format!("drag_down={dd:?}"));
    sim.frame(Some("u14_pulldown.png"));
    sim.release(206.0, 380.0);
    sim.idle(3);
    let marks1 = sim.app.marks.list(&sim.app.cur_key).len();
    sim.check("pull_down_bookmark", marks1 == marks0 + 1, &format!("marks {marks0} -> {marks1}"));
    // 再拉一次取消
    sim.drag_steps(206.0, 300.0, 206.0, 380.0, 8);
    sim.release(206.0, 380.0);
    sim.idle(3);
    sim.check("pull_down_bookmark_toggle", sim.app.marks.list(&sim.app.cur_key).len() == marks0, "");
    // 上下过伸无缝切换：上拉 → 下拉 → 再上拉，同一次按压里模式互相切换
    {
        sim.press(206.0, 450.0);
        sim.move_to(206.0, 360.0);
        sim.frame(None);
        let up1 = sim.app.v_drag.is_some() && sim.app.drag_down.is_none();
        sim.move_to(206.0, 560.0);
        sim.frame(Some("u14b_over_down.png"));
        let down = sim.app.drag_down.is_some() && sim.app.v_drag.is_none();
        sim.move_to(206.0, 330.0);
        sim.frame(Some("u14c_over_up.png"));
        let up2 = sim.app.v_drag.is_some() && sim.app.drag_down.is_none();
        sim.check(
            "overstretch_switch_modes",
            up1 && down && up2,
            &format!("up1={up1} down={down} up2={up2} v={:?} d={:?}", sim.app.v_drag, sim.app.drag_down),
        );
        sim.release(206.0, 330.0);
        sim.idle(14);
    }
    // 再拉一次留下书签，供后面抽屉「书签」页签用
    sim.drag_steps(206.0, 300.0, 206.0, 380.0, 8);
    sim.release(206.0, 380.0);
    sim.idle(3);
    sim.check("pull_down_bookmark_keep", sim.app.marks.list(&sim.app.cur_key).len() == marks0 + 1, "");

    // ---------------- 返回键：先收底栏，再退书 ----------------
    sim.tap_mid();
    sim.app.input.back = true;
    sim.frame(None);
    sim.idle(20);
    sim.check("back_closes_bars", !sim.app.bars_shown && sim.app.reading, &format!("bars={} reading={}", sim.app.bars_shown, sim.app.reading));
    sim.app.input.back = true;
    sim.frame(None);
    sim.idle(30);
    sim.check("back_closes_book", !sim.app.reading && matches!(sim.app.view, crate::app::View::Shelf), &format!("reading={}", sim.app.reading));

    // ---------------- 上滑返回书架 ----------------
    // （书已关，重新点书架封面打开，走真实开书路径）
    // 用书架真实网格几何（默认 3 列 / 2dp 内边距与间距 / 10dp 封面留白）算第 1 本书的封面中心，
    // 不能再按旧的 2 列 / 16dp 内边距硬编码，否则点歪到隔壁格子或空白区。
    let g = crate::app::ui::shelf_grid(412.0, sim.app.settings.shelf_cols as usize);
    let cell = (2.0 + g.cell_w * 0.5, 56.0 + 2.0 + 12.0 + g.cover_h * 0.5);
    sim.tap(cell.0, cell.1);
    sim.idle(12);
    sim.check("shelf_tap_opens_book", sim.app.reading && sim.app.reader.is_some(), &format!("reading={} view={:?}", sim.app.reading, sim.app.view));
    // 首次真实打开这本书：排版已被前面用例改过，磁盘缓存未必命中当前排版签名，
    // 允许后台分批统计完成即可（「命中缓存开书立即有总页数」由末尾 reopen_book_pages_cache_hit 单独验证）。
    for _ in 0..800 {
        if !sim.app.reader.as_ref().unwrap().pages_pending() {
            break;
        }
        sim.idle(1);
    }
    sim.check("pages_ready_after_open", !sim.app.reader.as_ref().unwrap().pages_pending(), &format!("pending={}", sim.app.reader.as_ref().unwrap().pages_pending()));
    let real_key = sim.app.cur_key.clone();
    sim.frame(Some("u15_open_by_tap.png"));
    if !sim.app.reading {
        sim.app.notes.clear("__uitest__");
        sim.app.marks.clear("__uitest__");
        restore(&snapshot);
        println!("UITEST DONE pass={} fail={}", sim.pass, sim.fail);
        return;
    }

    // ---------------- 跟手滑动翻页（仿真） ----------------
    let before_turn = {
        let r = sim.app.reader.as_ref().unwrap();
        (r.chapter, r.page, r.scroll)
    };
    sim.drag_steps(330.0, 430.0, 60.0, 430.0, 12);
    sim.check("drag_turn_follows_finger", sim.app.drag_turn.is_some(), &format!("drag_turn={}", sim.app.drag_turn.is_some()));
    sim.frame(Some("u16_drag_turn.png"));
    sim.release(60.0, 430.0);
    // 松手补完中途（滑出阶段）留一张帧，检查圆柱带与投影一起平滑滑出、没有彩条
    sim.idle(1);
    sim.frame(Some("u16b_release_mid.png"));
    // 仿真（纵向卷轴剥页）松手后 220ms ease-out 补完
    sim.idle(16);
    let after_turn = {
        let r = sim.app.reader.as_ref().unwrap();
        (r.chapter, r.page, r.scroll)
    };
    sim.check("drag_turn_commits", after_turn != before_turn && sim.app.drag_turn.is_none() && sim.app.turn.is_none(), &format!("{before_turn:?} -> {after_turn:?}"));
    sim.frame(Some("u17_after_turn.png"));
    // 右滑回上一页
    let mid_turn = after_turn;
    sim.drag_steps(60.0, 430.0, 330.0, 430.0, 12);
    sim.release(330.0, 430.0);
    sim.idle(24);
    let back_turn = {
        let r = sim.app.reader.as_ref().unwrap();
        (r.chapter, r.page, r.scroll)
    };
    sim.check("drag_turn_back", back_turn == before_turn && back_turn != mid_turn, &format!("{mid_turn:?} -> {back_turn:?}"));
    // 占位：等动画收尾（上面 idle(24) 已覆盖 0.22s + 余量）
    sim.check("drag_turn_no_stuck", sim.app.drag_turn.is_none() && sim.app.turn.is_none(), &format!("drag={} turn={}", sim.app.drag_turn.is_some(), sim.app.turn.is_some()));
    // 点按翻页（仿真）：右侧热区轻点 → 纵向卷轴剥页 0.24s；中途留一帧看圆柱带，落地后页变了
    sim.tap(360.0, 430.0);
    sim.idle(5);
    sim.check("tap_peel_running", sim.app.turn.is_some(), &format!("turn={}", sim.app.turn.is_some()));
    sim.frame(Some("u17a_tap_peel_mid.png"));
    sim.idle(14);
    let tap_after = {
        let r = sim.app.reader.as_ref().unwrap();
        (r.chapter, r.page, r.scroll)
    };
    sim.check("tap_peel_commits", tap_after != before_turn && sim.app.turn.is_none(), &format!("{before_turn:?} -> {tap_after:?}"));
    // 点按回上一页（左侧热区）
    sim.tap(50.0, 430.0);
    sim.idle(18);
    let tap_back = {
        let r = sim.app.reader.as_ref().unwrap();
        (r.chapter, r.page, r.scroll)
    };
    sim.check("tap_peel_back", tap_back == before_turn && tap_back != tap_after && sim.app.turn.is_none(), &format!("{tap_after:?} -> {tap_back:?}"));
    // ---------------- 快速连续拖动（上一次松手补完还没落地就再划）：直接落位再起拖，fx 不能被两套状态来回写 ----------------
    // 页数口径用全书当前页号（跨章也连续）；pages.txt 已恢复，book_page 有值。
    let bp = |app: &mut crate::app::App| app.reader.as_mut().and_then(|r| r.book_page().0).unwrap_or(usize::MAX);
    {
        let bp1 = bp(&mut sim.app);
        sim.drag_steps(330.0, 430.0, 120.0, 430.0, 8);
        sim.release(120.0, 430.0);
        sim.idle(2); // 旧翻页 0.22s 松手补完进行中
        sim.press(330.0, 430.0);
        sim.move_to(280.0, 430.0);
        sim.frame(None);
        let restart_ok = sim
            .app
            .drag_turn
            .as_ref()
            .is_some_and(|d| d.release.is_none() && d.fx < 0.0);
        sim.check(
            "rapid_drag_restarts_tracking",
            restart_ok,
            &format!("drag={:?}", sim.app.drag_turn.as_ref().map(|d| (d.fx, d.release.is_some()))),
        );
        sim.move_to(130.0, 430.0);
        sim.frame(None);
        sim.release(130.0, 430.0);
        sim.idle(22);
        let bp3 = bp(&mut sim.app);
        sim.check("rapid_drag_two_pages", bp3 == bp1 + 2, &format!("{bp1} -> {bp3}"));
        // 划回原位，恢复后面的测试起点
        sim.drag_steps(120.0, 430.0, 330.0, 430.0, 8);
        sim.release(330.0, 430.0);
        sim.idle(22);
        sim.drag_steps(120.0, 430.0, 330.0, 430.0, 8);
        sim.release(330.0, 430.0);
        sim.idle(22);
        let bp4 = bp(&mut sim.app);
        sim.check("rapid_drag_restored", bp4 == bp1, &format!("{bp1} -> {bp4}"));
    }
    // ---------------- 拖动中途换向：往左拖下一页 → 不松手拖回起点右侧 → 直接改拖上一页 ----------------
    {
        let saved = {
            let r = sim.app.reader.as_ref().unwrap();
            (r.chapter, r.page)
        };
        let mid_ok = {
            if let Some(r) = sim.app.reader.as_mut() {
                r.load_chapter(0);
                r.relayout(None);
                if r.page_count() > 1 {
                    r.goto_page(1);
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        sim.app.canvas_key = None;
        sim.app.canvas = None;
        sim.app.canvas_missing = None;
        sim.app.after_page_change();
        sim.idle(3);
        if mid_ok {
            let bp_mid = bp(&mut sim.app);
            sim.drag_steps(330.0, 430.0, 60.0, 430.0, 8);
            sim.move_to(380.0, 430.0);
            sim.idle(1);
            let sw = sim
                .app
                .drag_turn
                .as_ref()
                .is_some_and(|d| d.dir == -1 && d.switched && d.fx > 0.0);
            sim.release(380.0, 430.0);
            sim.idle(22);
            let bp_back = bp(&mut sim.app);
            sim.check(
                "drag_switch_direction_midway",
                sw && bp_back + 1 == bp_mid,
                &format!("sw={sw} page {bp_mid} -> {bp_back}"),
            );
        }
        // 恢复位置，后续连点测试起点不变
        if let Some(r) = sim.app.reader.as_mut() {
            r.load_chapter(saved.0);
            r.goto_page(saved.1);
        }
        sim.app.canvas_key = None;
        sim.app.canvas = None;
        sim.app.canvas_missing = None;
        sim.app.after_page_change();
        sim.idle(3);
    }
    // ---------------- 快速连点翻页（仿真） ----------------
    let bp0 = bp(&mut sim.app);
    // 双击不再触发选词/划线（旧行为）：连点两下 = 连翻两页、无选区、无笔记浮窗
    sim.tap(360.0, 430.0);
    sim.tap(360.0, 430.0);
    sim.idle(2);
    let dbl_ok = sim
        .app
        .reader
        .as_ref()
        .is_some_and(|r| r.sel.is_none())
        && sim.app.note_edit.is_none()
        && sim.app.turn.is_some();
    sim.check("double_tap_no_select", dbl_ok, &format!("sel={} note={} turn={}", sim.app.reader.as_ref().is_some_and(|r| r.sel.is_some()), sim.app.note_edit.is_some(), sim.app.turn.is_some()));
    sim.idle(18);
    let bp2 = bp(&mut sim.app);
    sim.check("double_tap_turns_two_pages", bp2 == bp0 + 2 && sim.app.turn.is_none(), &format!("{bp0} -> {bp2}"));
    // 再连点 5 下右侧热区（每下间隔 3 帧 ≈ 48ms < 240ms，前一下动画未结束就点下一下）：每下都要落地
    for _ in 0..5 {
        sim.tap(360.0, 430.0);
        sim.idle(3);
    }
    let chained = sim.app.turn.is_some();
    sim.frame(Some("u17b_rapid_taps_mid.png"));
    sim.idle(20);
    let bp7 = bp(&mut sim.app);
    sim.check("rapid_taps_chain_running", chained, &format!("turn={chained}"));
    sim.check("rapid_taps_each_counts", bp7 == bp2 + 5 && sim.app.turn.is_none() && sim.app.drag_turn.is_none(), &format!("{bp2} -> {bp7} (want +5)"));
    // 连点左热区 5 下回退（x=20 落在左边距空白里，避开长按产生的划线命中区），精确回到连点前
    for _ in 0..5 {
        sim.tap(20.0, 430.0);
        sim.idle(3);
    }
    sim.idle(20);
    let bp7b = bp(&mut sim.app);
    sim.check("rapid_taps_back", bp7b == bp2 && sim.app.turn.is_none(), &format!("{bp7} -> {bp7b} (want {bp2})"));
    // 右热区更快连打 8 下（每下间隔 1 帧 ≈ 48ms）：不卡死、不丢拍
    for _ in 0..8 {
        sim.tap(360.0, 430.0);
        sim.idle(1);
    }
    sim.idle(24);
    let bp15 = bp(&mut sim.app);
    sim.check("rapid_taps_burst8", bp15 == bp2 + 8 && sim.app.turn.is_none() && sim.app.drag_turn.is_none(), &format!("{bp7b} -> {bp15} (want {})", bp2 + 8));
    // 左热区同样快速连打 8 下回退
    for _ in 0..8 {
        sim.tap(20.0, 430.0);
        sim.idle(1);
    }
    sim.idle(24);
    let bp8b = bp(&mut sim.app);
    sim.check("rapid_taps_burst8_back", bp8b == bp2 && sim.app.turn.is_none(), &format!("{bp15} -> {bp8b} (want {bp2})"));
    // 直接跳回连点前位置（不依赖热区命中），保证后续用例起点不变
    if let Some(r) = sim.app.reader.as_mut() {
        r.load_chapter(before_turn.0);
        r.goto_page(before_turn.1);
    }
    sim.app.after_page_change();
    sim.idle(3);
    let bp_restore = {
        let r = sim.app.reader.as_ref().unwrap();
        (r.chapter, r.page, r.scroll)
    };
    let bp_r = bp(&mut sim.app);
    sim.check("rapid_taps_restore", bp_restore == before_turn && bp_r == bp0, &format!("{bp_restore:?} want {before_turn:?} bp {bp_r} want {bp0}"));
    // 拖到 60% 再回拉 >50dp 松手 → 取消翻页（逆向手册 §2 cancel 条件）
    let cur_pos = {
        let r = sim.app.reader.as_ref().unwrap();
        (r.chapter, r.page, r.scroll)
    };
    sim.drag_steps(360.0, 430.0, 120.0, 430.0, 10);
    sim.move_to(230.0, 430.0);
    sim.release(230.0, 430.0);
    sim.idle(20);
    let pos_after_pullback = {
        let r = sim.app.reader.as_ref().unwrap();
        (r.chapter, r.page, r.scroll)
    };
    sim.check("drag_pullback_cancels", pos_after_pullback == cur_pos && sim.app.turn.is_none() && sim.app.drag_turn.is_none(), &format!("{cur_pos:?} -> {pos_after_pullback:?}"));
    // 全书页数统计完成 → 落盘 pages.txt；下次打开同书同排版直接恢复，不重排整本
    sim.idle(8);
    {
        let r = sim.app.reader.as_ref().unwrap();
        let sig = r.pages_cache_sig();
        let key = sim.app.cur_key.clone();
        let cached = sim.app.pages_memo.get(&key, &sig).is_some();
        let pending = r.pages_pending();
        let nch = r.book.chapters.len();
        sim.check("pages_cache_saved", cached && !pending, &format!("cached={} pending={} chapters={}", cached, pending, nch));
    }

    // ---------------- 搜索 ----------------
    let needle: String = {
        let r = sim.app.reader.as_ref().unwrap();
        let t: &[char] = &r.view.text;
        let mut s = String::new();
        for ch in t.iter().skip(30) {
            if !ch.is_whitespace() && !ch.is_ascii_punctuation() {
                s.push(*ch);
                break;
            }
        }
        s
    };
    sim.tap_mid();
    sim.tap(412.0 - 25.0, 28.0); // 顶栏搜索图标在屏幕顶部
    sim.idle(3);
    sim.check("search_opens", sim.app.show_search, "");
    if sim.app.show_search {
        sim.app.input.push_text(&needle);
        sim.frame(None);
        // 防抖：刚敲完字先不扫本章（避免输入法连打时逐字卡顿、重算）
        sim.check("search_typing_debounced", sim.app.search_hits.is_empty() && sim.app.search_dirty, &format!("hits={} dirty={}", sim.app.search_hits.len(), sim.app.search_dirty));
        sim.idle(14); // 等防抖到期（>0.16s）
        sim.check("search_has_hits", !sim.app.search_hits.is_empty(), &format!("q={needle:?} hits={}", sim.app.search_hits.len()));
        sim.frame(Some("u18_search.png"));
        if !sim.app.search_hits.is_empty() {
            // 点第一条结果 → 跳转并关闭搜索
            sim.tap(206.0, 56.0 + 4.0 + 28.0 + 24.0);
            sim.idle(6);
            sim.check("search_result_jump_closes", !sim.app.show_search && !sim.app.bars_shown, &format!("search={} bars={}", sim.app.show_search, sim.app.bars_shown));
        }
        if sim.app.show_search {
            sim.tap(24.0, 28.0);
            sim.idle(3);
            sim.check("search_back_closes", !sim.app.show_search, "");
        }
    }

    // ---------------- 抽屉：书签 / 笔记页签 ----------------
    if sim.app.bars_shown {
        sim.tap_mid();

        sim.idle(8);
    }
    // 真实书 key 下再拉一次留下书签、长按留一条笔记，供抽屉「书签 / 笔记」页签用
    let real_marks0 = sim.app.marks.list(&real_key).len();
    sim.drag_steps(206.0, 300.0, 206.0, 380.0, 8);
    sim.release(206.0, 380.0);
    sim.idle(3);
    sim.check("pull_down_bookmark_real_key", sim.app.marks.list(&real_key).len() == real_marks0 + 1, "");
    // 先再造一条笔记（前面那条已删）；从有正文可点的页起手，避免搜索命中页 / 封面页落在图片上长按不触发选区。
    let mut note_tp = None;
    let nch = sim.app.reader.as_ref().map(|r| r.book.chapters.len()).unwrap_or(0);
    for ch in 0..nch.min(12) {
        {
            let r = sim.app.reader.as_mut().unwrap();
            r.load_chapter(ch);
            r.relayout(None);
            r.snap_to_page();
            r.sel = None;
            r.anchor = None;
            r.press = None;
            sim.app.canvas_key = None;
            sim.app.canvas = None;
            sim.app.canvas_missing = None;
            sim.app.drag_turn = None;
            sim.app.turn = None;
            sim.app.v_drag = None;
            sim.app.stretch_back = None;
            sim.app.press = None;
            sim.app.note_edit = None;
        }
        sim.idle(2);
        if let Some(p) = sim.text_point() {
            note_tp = Some(p);
            break;
        }
    }
    if let Some((tx_, ty_)) = note_tp {
        sim.press(tx_, ty_);
        sim.idle(32);
        sim.release(tx_, ty_);
        sim.idle(2);
        if let Some(ne) = sim.app.note_edit.as_mut() {
            // 新选区默认只选中不划线；模拟点一下样式格激活后再提交。
            ne.active = true;
        }
        if sim.app.note_edit.is_some() {
            sim.app.commit_note();
            sim.idle(2);
        }
    }
    sim.check("note_created_again", !sim.app.notes.list(&real_key).is_empty(), "");
    sim.tap_mid();
    let iw = (412.0f32 / 3.0).min(140.0);
    let x0 = 206.0 - iw * 1.5;
    let btn_y = (892.0 - 196.0) + 56.0 + 64.0 + 38.0;
    sim.tap(x0 + iw * 0.5, btn_y);
    sim.idle(32);
    let (dw, d_tab_y, d_top) = drawer_geom(&sim);
    let tab_cx = |i: f32| (dw / 3.0) * (i + 0.5);
    sim.tap(tab_cx(0.0), d_tab_y);
    sim.idle(3);
    sim.check("drawer_tab_marks", sim.app.toc_tab == 0, &format!("tab={}", sim.app.toc_tab));
    sim.frame(Some("u19_marks.png"));
    sim.tap(dw * 0.5, d_top + 30.0);
    sim.idle(6);
    sim.check("marks_row_jump_closes", !sim.app.sidebar, &format!("sidebar={}", sim.app.sidebar));
    sim.idle(32);
    if !sim.app.bars_shown {
        sim.tap_mid();
    }
    sim.tap(x0 + iw * 0.5, btn_y);
    sim.idle(32);
    sim.tap(tab_cx(1.0), d_tab_y);
    sim.idle(3);
    sim.check("drawer_tab_notes", sim.app.toc_tab == 1, &format!("tab={}", sim.app.toc_tab));
    sim.frame(Some("u20_notes.png"));
    sim.tap(dw * 0.5, d_top + 30.0);
    sim.idle(6);
    sim.check("notes_row_jump_closes", !sim.app.sidebar, "");
    sim.idle(32);

    // ---------------- 上滑返回书架 ----------------
    if sim.app.bars_shown {
        sim.tap_mid();

        sim.idle(8);
    }
    // 2c') 微微横滑（过起拖阈值就松手）即翻页：滑动/仿真统一「出动画放手就触发」
    {
        let before = sim.app.reader.as_ref().map(|r| (r.chapter, r.page, r.scroll));
        sim.press(300.0, 420.0);
        sim.move_to(288.0, 420.0);
        sim.frame(None);
        let started = sim.app.drag_turn.is_some();
        sim.release(288.0, 420.0);
        sim.idle(20);
        let after = sim.app.reader.as_ref().map(|r| (r.chapter, r.page, r.scroll));
        let moved = before.is_some() && after.is_some() && {
            let (b, a) = (before.unwrap(), after.unwrap());
            a.0 != b.0 || a.1 != b.1 || (a.2 - b.2).abs() > 1.0
        };
        sim.check(
            "slide_micro_swipe_commits",
            started && moved,
            &format!("started={started} before={before:?} after={after:?}"),
        );
    }
    // 2c'') 关闭上滑返回时，上拉完全不触发过伸 / 返回
    {
        sim.app.settings.swipe_back = false;
        sim.drag_steps(4.0, 560.0, 4.0, 320.0, 8);
        let no_over = sim.app.v_drag.is_none();
        sim.check("swipe_back_disabled_no_overstretch", no_over && sim.app.reading, &format!("v_drag={:?} reading={}", sim.app.v_drag, sim.app.reading));
        sim.release(4.0, 320.0);
        sim.idle(12);
        sim.app.settings.swipe_back = true;
        if sim.app.bars_shown {
            sim.tap_mid();
            sim.idle(8);
        }
    }
    sim.drag_steps(4.0, 560.0, 4.0, 260.0, 10);
    sim.check("v_drag_indicator", sim.app.v_drag.is_some(), &format!("v_drag={:?}", sim.app.v_drag));
    sim.frame(Some("u21_swipe_back.png"));
    sim.release(4.0, 260.0);
    sim.idle(25);
    sim.check("swipe_back_shelf", !sim.app.reading && matches!(sim.app.view, crate::app::View::Shelf), &format!("reading={} view={:?}", sim.app.reading, sim.app.view));
    // 退回书架的 0.38s 防误触保护结束后再操作书架
    sim.idle(26);

    // ---------------- 书架：长按进入编辑 → 完成；我的 → 阅读设置 → 返回 ----------------
    sim.press(cell.0, cell.1);
    sim.idle(25);
    // 长按到点立刻弹菜单（不必等松手）
    sim.check("shelf_longpress_menu_immediate", sim.app.shelf_edit, "");
    sim.idle(15);
    sim.release(cell.0, cell.1);
    sim.idle(2);
    sim.check("shelf_longpress_edit", sim.app.shelf_edit, "");
    sim.frame(Some("u22_shelf_edit.png"));
    if sim.app.shelf_edit {
        // 编辑态点「详情」（顶栏最右 48dp，i=2）→ 参考阅读器书籍详情浮窗（压在书架上、外部压暗）
        sim.tap(412.0 - 4.0 - 96.0 - 24.0, 28.0); // 「详情」是右侧三个图标里最左那个
        sim.idle(2);
        sim.check(
            "shelf_detail_dialog",
            matches!(sim.app.view, crate::app::View::Detail(_)) && sim.app.detail_list.len() >= 1,
            &format!("view={:?} list={}", sim.app.view, sim.app.detail_list.len()),
        );
        sim.frame(Some("u22b_shelf_detail.png"));
        // 位置条可点：跳到导入列表并蓝框标出这本书
        sim.tap(206.0, 494.0);
        sim.idle(3);
        let hlit = sim.app.import.as_ref().and_then(|i| i.highlight.clone());
        sim.check(
            "detail_loc_jumps_import",
            matches!(sim.app.view, crate::app::View::Import) && hlit.is_some(),
            &format!("view={:?} hl={:?}", sim.app.view, hlit.as_ref().map(|p| p.file_name().map(|s| s.to_string_lossy().to_string()))),
        );
        sim.frame(Some("u22b2_import_located.png"));
        // 已导入的书：行内显示绿勾，但不能点选、也不能被「全选」选进待导入集合
        if let Some(imp) = sim.app.import.as_ref() {
            let idx = imp.highlight.as_ref().and_then(|hp| imp.found.iter().position(|f| &f.path == hp));
            if let Some(i) = idx {
                let list_y = 56.0 + 44.0 + 46.0;
                let row_y = list_y - sim.app.view_scroll + i as f32 * 62.0 + 31.0;
                if row_y > list_y + 4.0 && row_y < 892.0 - 58.0 - 4.0 {
                    sim.tap(200.0, row_y);
                    sim.idle(2);
                }
                sim.tap(264.0, 56.0 + 44.0 + 23.0); // 「全选」
                sim.idle(2);
                let no_imp_selected = sim
                    .app
                    .import
                    .as_ref()
                    .map(|im| {
                        let imp_path = &im.found[i].path;
                        !im.sel.contains(imp_path)
                            && im.sel.len() < im.found.len()
                            && im.dir_sel.is_empty()
                    })
                    .unwrap_or(false);
                sim.check("imported_not_selectable", no_imp_selected, &format!("sel={}", sim.app.import.as_ref().map(|im| im.sel.len()).unwrap_or(99)));
                sim.tap(264.0, 56.0 + 44.0 + 23.0); // 取消全选，恢复空选择
                sim.idle(2);
            }
        }
        sim.app.input.back = true;
        sim.frame(None);
        sim.idle(3);
        // 详情 → 导入页 → 返回书架：必须解除选中与操作顶栏状态，回到普通书架
        sim.check(
            "detail_loc_back_shelf_clears_edit",
            matches!(sim.app.view, crate::app::View::Shelf)
                && !sim.app.shelf_edit
                && sim.app.shelf_sel.is_empty(),
            &format!("view={:?} edit={} sel={}", sim.app.view, sim.app.shelf_edit, sim.app.shelf_sel.len()),
        );
        // 普通书架状态点空白不应再弹回编辑态
        sim.tap(8.0, 870.0);
        sim.idle(2);
        sim.check(
            "detail_loc_back_no_edit_resume",
            matches!(sim.app.view, crate::app::View::Shelf) && !sim.app.shelf_edit,
            &format!("view={:?} edit={}", sim.app.view, sim.app.shelf_edit),
        );
        // 重新长按第一本进入编辑态，再多选两本测详情左右滑切书（先越过返回书架的防误触窗口）
        sim.idle(25);
        sim.press(cell.0, cell.1);
        sim.idle(25);
        sim.release(cell.0, cell.1);
        sim.idle(2);
        sim.check("shelf_reenter_edit", sim.app.shelf_edit, "");
        // 编辑态底图快照：快速重复选中/取消时底图应复用（done_seq 等 key 不变）、徽标随 shelf_sel 变化
        sim.idle(20); // 越过长按进入编辑后的 0.25s 防误触窗口再点选第二本
        let g2 = crate::app::ui::shelf_grid(412.0, sim.app.settings.shelf_cols as usize);
        let cell2 = (2.0 + g2.cell_w * 1.5, 56.0 + 2.0 + 12.0 + g2.cover_h * 0.5);
        let had_bg = sim.app.shelf_edit_bg.is_some();
        let bg_seq = sim.app.shelf_edit_bg.as_ref().map(|k| k.0);
        let sel0 = sim.app.shelf_sel.len();
        // 回拨防误触计时，点第一本（有书）反复选中/取消
        sim.app.shelf_edit_at = sim.app.time - 1.0;
        sim.tap(cell.0, cell.1);
        sim.idle(1);
        let sel1 = sim.app.shelf_sel.len();
        sim.tap(cell.0, cell.1);
        sim.idle(1);
        let bg_kept = sim.app.shelf_edit_bg.as_ref().map(|k| k.0) == bg_seq;
        sim.check(
            "shelf_edit_bg_reused_on_toggle",
            had_bg && bg_kept && sel1 != sel0 && sim.app.shelf_sel.len() == sel0,
            &format!("had_bg={had_bg} bg_kept={bg_kept} sel={sel0}->{sel1}->{}", sim.app.shelf_sel.len()),
        );
        // 多选两本 → 浮窗内左滑切到下一本（`1 / N` 分页）
        sim.tap(cell2.0, cell2.1);
        sim.idle(3);
        if sim.app.shelf_sel.len() >= 2 {
            sim.tap(412.0 - 4.0 - 96.0 - 24.0, 28.0); // 「详情」是右侧三个图标里最左那个
            sim.idle(2);
            let n0 = sim.app.detail_list.len();
            // 卡片空白处（位置条下方、分页上方）从右往左滑
            sim.drag_steps(300.0, 560.0, 120.0, 560.0, 8);
            sim.release(120.0, 560.0);
            sim.idle(1);
            let anim_mid = sim.app.detail_anim;
            sim.idle(14); // 等 0.18s 平滑过渡动画结束再切到下一页
            sim.check(
                "shelf_detail_swipe_next",
                n0 >= 2 && anim_mid && sim.app.detail_idx == 1 && matches!(sim.app.view, crate::app::View::Detail(_)),
                &format!("n={n0} anim={anim_mid} idx={}", sim.app.detail_idx),
            );
            sim.frame(Some("u22c_shelf_detail_p2.png"));
            sim.tap(8.0, 870.0);
            sim.idle(2);
        }
        // 编辑态「完成 ✓」在顶栏最左（4..52dp）
        sim.tap(28.0, 28.0);
        sim.idle(3);
        sim.check("shelf_edit_done", !sim.app.shelf_edit, "");
    }
    sim.check("shelf_longpress_did_not_open", !sim.app.reading, "");
    let rr_tab = sim.app.redraw_requests.get();
    sim.tap(412.0 * 0.75, 892.0 - 28.0);
    sim.idle(3);
    // 点击发生在绘制书架期间，必须当帧请求重绘，否则要等鼠标移动才切到「设置」，体感随机卡一下
    sim.check("nav_my_tab", sim.app.shelf_tab == 1 && sim.app.redraw_requests.get() > rr_tab, &format!("tab={} redraws={}", sim.app.shelf_tab, sim.app.redraw_requests.get() - rr_tab));
    // 「设置（原我的）」→ 书架列数：默认 3 列；点 + 变 4 列，点 − 回到 3 列
    // 行高：普通行 62，置顶/无边框化紧凑行 40 → index 3 中心 = 72 + 2*62 + 40 + 31。
    sim.check("shelf_cols_default_3", sim.app.settings.shelf_cols == 3, &format!("cols={}", sim.app.settings.shelf_cols));
    {
        let cy_row = 56.0 + 16.0 + 62.0 * 2.0 + 40.0 + 31.0;
        let inc_x = 412.0 - 12.0 - 12.0 - 18.0;
        let dec_x = 412.0 - 12.0 - 12.0 - 108.0 + 18.0;
        sim.tap(inc_x, cy_row);
        sim.idle(2);
        sim.check("my_shelf_cols_inc", sim.app.settings.shelf_cols == 4, &format!("cols={}", sim.app.settings.shelf_cols));
        sim.frame(Some("u23a_my_cols4.png"));
        sim.tap(dec_x, cy_row);
        sim.idle(2);
        sim.check("my_shelf_cols_dec", sim.app.settings.shelf_cols == 3, &format!("cols={}", sim.app.settings.shelf_cols));
    }
    // 「我的」→ 内存控制：自动 → 省内存 → 均衡 → 大内存，实时改预算并保存
    {
        let cy_mem = 56.0 + 16.0 + 62.0 * 2.0 + 40.0 + 62.0 + 31.0;
        let inc_x = 412.0 - 12.0 - 12.0 - 18.0;
        let dec_x = 412.0 - 12.0 - 12.0 - 108.0 + 18.0;
        let b_auto = crate::budget::current();
        sim.check("mem_mode_default_auto", sim.app.settings.mem_mode == 0, &format!("mode={}", sim.app.settings.mem_mode));
        sim.tap(inc_x, cy_mem);
        sim.idle(2);
        let b_low = crate::budget::current();
        sim.check(
            "my_mem_low",
            sim.app.settings.mem_mode == 1 && b_low.cover_bytes < b_auto.cover_bytes && b_low.img_bytes == 24 << 20,
            &format!("mode={} cover={} img={}", sim.app.settings.mem_mode, b_low.cover_bytes >> 20, b_low.img_bytes >> 20),
        );
        sim.tap(inc_x, cy_mem);
        sim.idle(2);
        let b_bal = crate::budget::current();
        sim.check(
            "my_mem_balanced",
            sim.app.settings.mem_mode == 2 && b_bal.cover_bytes > b_low.cover_bytes,
            &format!("mode={} cover={}", sim.app.settings.mem_mode, b_bal.cover_bytes >> 20),
        );
        sim.frame(Some("u23b_my_memory.png"));
        sim.tap(inc_x, cy_mem);
        sim.idle(2);
        let b_high = crate::budget::current();
        sim.check(
            "my_mem_high",
            sim.app.settings.mem_mode == 3 && b_high.img_bytes > b_bal.img_bytes && b_high.page_pages >= b_bal.page_pages,
            &format!("mode={} img={} pages={}", sim.app.settings.mem_mode, b_high.img_bytes >> 20, b_high.page_pages),
        );
        for _ in 0..3 {
            sim.tap(dec_x, cy_mem);
            sim.idle(1);
        }
        let b_back = crate::budget::current();
        sim.check(
            "my_mem_back_to_auto",
            sim.app.settings.mem_mode == 0 && b_back.img_bytes == b_auto.img_bytes && b_back.cover_bytes == b_auto.cover_bytes,
            &format!("mode={} img={}", sim.app.settings.mem_mode, b_back.img_bytes >> 20),
        );
        let saved = std::fs::read_to_string(crate::settings::data_dir().join("settings.txt")).unwrap_or_default();
        sim.check("my_mem_persisted", saved.contains("mem_mode=0") && saved.contains("ver=11"), "");
    }
    // 「阅读设置」下方并列一行：置顶 / 无边框化（桌面端）；并与阅读弹出设置共用同一份状态
    {
        let row_y = 56.0 + 16.0 + 62.0 * 2.0 + 20.0;
        let top_x = 12.0 + (412.0 - 24.0) * 0.5 - 16.0 - 26.0;
        let border_x = 412.0 - 12.0 - 16.0 - 26.0;
        let t0 = sim.app.settings.top;
        let b0 = sim.app.settings.borderless;
        sim.tap(top_x, row_y);
        sim.idle(2);
        sim.check("my_top_toggle_on", t0 == false && sim.app.settings.top, &format!("{t0}->{}", sim.app.settings.top));
        sim.tap(border_x, row_y);
        sim.idle(2);
        sim.check("my_borderless_toggle_on", b0 == false && sim.app.settings.borderless, &format!("{b0}->{}", sim.app.settings.borderless));
        sim.frame(Some("u23a_my_window_opts.png"));
        // 开关切换只标脏、不逐次同步写盘；模拟延迟落盘到期后应写入 settings.txt
        sim.check("my_window_opts_deferred_dirty", sim.app.settings_dirty_at.is_some(), "");
        sim.app.flush_deferred_saves();
        let saved = std::fs::read_to_string(crate::settings::data_dir().join("settings.txt")).unwrap_or_default();
        sim.check("my_window_opts_persisted", saved.contains("top=1") && saved.contains("borderless=1"), "");
    }
    // 「阅读设置」行：card.y = 56+12+4 + 62
    sim.tap(206.0, 56.0 + 16.0 + 62.0 + 31.0);
    sim.idle(3);
    sim.check("my_row_settings", matches!(sim.app.view, crate::app::View::Settings), &format!("view={:?}", sim.app.view));
    sim.frame(Some("u23_settings.png"));
    // 阅读弹出设置状态同步：设置页里置顶/无边框化开关也显示为开，点一下两边一起变回关
    {
        let tx = 412.0 - 12.0 - 72.0 + 28.0;
        let top_y = 56.0 + 10.0 + 30.0 + 4.0 + 54.0 + 27.0;
        let border_y = top_y + 54.0;
        sim.tap(tx, top_y);
        sim.idle(2);
        sim.tap(tx, border_y);
        sim.idle(2);
        sim.check(
            "settings_window_opts_sync",
            !sim.app.settings.top && !sim.app.settings.borderless,
            &format!("top={} borderless={}", sim.app.settings.top, sim.app.settings.borderless),
        );
    }
    // 界面缩放步进器：连续点 3 下只累计待应用值（不立刻换 scale），空闲 80ms 后一次性应用；
// 再点回 100% 也走同一套防抖并落盘。
    {
        let scale_y = 56.0 + 10.0 + 30.0 + 4.0 + 27.0;
        let inc_x = 412.0 - 12.0 - 12.0 - 18.0;
        let s0 = sim.app.settings.ui_scale;
        sim.tap(inc_x, scale_y);
        sim.tap(inc_x, scale_y);
        sim.tap(inc_x, scale_y);
        sim.check(
            "ui_scale_debounce_pending",
            sim.app.ui_scale_pending.is_some_and(|v| (v - (s0 + 0.15)).abs() < 1e-3)
                && (sim.app.settings.ui_scale - s0).abs() < 1e-4,
            &format!("pending={:?} applied={:.2} shown={:.2}", sim.app.ui_scale_pending, sim.app.settings.ui_scale, sim.app.ui_scale_shown()),
        );
        sim.idle(8);
        let s1 = sim.app.settings.ui_scale;
        sim.check(
            "ui_scale_debounce_applied",
            sim.app.ui_scale_pending.is_none() && (s1 - (s0 + 0.15)).abs() < 1e-3,
            &format!("pending={:?} applied={:.2}", sim.app.ui_scale_pending, s1),
        );
        // scale 应用后逻辑宽度变成 412/(1.15)，减号要按新逻辑坐标点。
        let w1 = 412.0 / (s0 + 0.15);
        let dec_x1 = w1 - 24.0 - 192.0 + 18.0;
        sim.tap(dec_x1, scale_y);
        sim.tap(dec_x1, scale_y);
        sim.tap(dec_x1, scale_y);
        sim.idle(8);
        let saved = std::fs::read_to_string(crate::settings::data_dir().join("settings.txt")).unwrap_or_default();
        sim.check(
            "ui_scale_debounce_restore",
            sim.app.ui_scale_pending.is_none()
                && (sim.app.settings.ui_scale - s0).abs() < 1e-3
                && saved.contains(&format!("ui_scale={}", s0)),
            &format!("applied={:.2} saved_scale? {}", sim.app.settings.ui_scale, saved.lines().find(|l| l.starts_with("ui_scale=")).unwrap_or("?")),
        );
    }
    // 阅读设置页已去掉与书架「设置」页重复的「数据与系统」卡片，内容不再溢出；
    // 拖动后滚动量应回到 0（不能出现负滚动或卡在中间）。
    let max_sc = {
        let g1 = 4.0f32;
        let row = 54.0f32;
        let content_h = 12.0 + 30.0 + (g1 * row + 8.0) + 14.0 + 30.0 + (3.0 * row + 8.0) + 14.0 + 30.0 + (2.0 * row + 8.0) + 30.0 + 46.0;
        (content_h - (892.0 - 56.0)).max(0.0)
    };
    sim.drag_steps(206.0, 760.0, 206.0, 380.0, 10);
    sim.release(206.0, 380.0);
    sim.idle(2);
    sim.check("settings_scroll_to_bottom", (sim.app.settings_scroll - max_sc).abs() < 2.0, &format!("scroll={:.1} max={:.1}", sim.app.settings_scroll, max_sc));
    sim.frame(Some("u23b_settings_bottom.png"));
    sim.app.input.back = true;
    sim.frame(None);
    sim.idle(3);
    sim.check("settings_back", matches!(sim.app.view, crate::app::View::Shelf) && sim.app.shelf_tab == 1, &format!("view={:?}", sim.app.view));
    // 书架「设置」→「数据备份」→ 返回：应回到书架设置页（tab=1），而不是掉进阅读设置页。
    {
        sim.app.view = crate::app::View::Settings;
        sim.app.settings_sub = 2;
        sim.app.shelf_tab = 1;
        sim.app.input.back = true;
        sim.frame(None);
        sim.idle(3);
        sim.check(
            "backup_back_to_my",
            matches!(sim.app.view, crate::app::View::Shelf) && sim.app.shelf_tab == 1 && sim.app.settings_sub == 0,
            &format!("view={:?} tab={} sub={}", sim.app.view, sim.app.shelf_tab, sim.app.settings_sub),
        );
    }
    sim.app.input.back = true;
    let rr_back = sim.app.redraw_requests.get();
    sim.frame(None);
    sim.idle(3);
    sim.check("my_back_to_shelf", sim.app.shelf_tab == 0 && sim.app.redraw_requests.get() > rr_back, &format!("tab={} redraws={}", sim.app.shelf_tab, sim.app.redraw_requests.get() - rr_back));
    // 从设置退回书架的防误触保护结束
    sim.idle(26);

    // ---------------- 书架：长按拖拽 → 换位 / 合并文件夹 / 文件夹页（1:1） ----------------
    {
        // 收尾：退回书架顶层、非编辑态
        sim.app.view = crate::app::View::Shelf;
        sim.app.shelf_tab = 0;
        sim.app.shelf_edit = false;
        sim.app.shelf_sel.clear();
        sim.app.shelf_scroll = 0.0;
        sim.app.shelf_scroll_target = 0.0;
        sim.idle(2);
        let g = crate::app::ui::shelf_grid(412.0, sim.app.settings.shelf_cols as usize);
        // 文件夹页是底部 80% 浮层：sheet 顶部即内容区起点，文件夹名放在上方 20% 暗色区里
        let f_sheet_y = 892.0 - (892.0f32 * 0.80).round();
        let f_top = f_sheet_y;
        let f_name_y = f_sheet_y - 88.0 * 0.42;
        let cell_c = |i: usize| -> (f32, f32) {
            let row = i / g.cols;
            let col = i % g.cols;
            let cx = 2.0 + col as f32 * (g.cell_w + 2.0);
            let cy = 56.0 + 2.0 + row as f32 * (g.cell_h + 2.0);
            (cx, cy)
        };
        // 书封中心（也是「合并为核心区」中心）
        let cover_c = |i: usize| -> (f32, f32) {
            let (cx, cy) = cell_c(i);
            (cx + 10.0 + g.cover_w * 0.5, cy + 12.0 + g.cover_h * 0.5)
        };
        let n_books = sim.app.lib.entries.len();
        sim.check("shelf_drag_fixture", n_books >= 2 && sim.app.lib.folders.is_empty(), &format!("books={n_books} folders={}", sim.app.lib.folders.len()));
        if n_books >= 2 {
            // 1) 长按书 B（下标 1）拖到书 A（下标 0）封面正中央 → 合并成文件夹
            let (p1x, p1y) = cover_c(1);
            let (p0x, p0y) = cover_c(0);
            let b_path = sim.app.lib.entries[1].path.clone();
            let a_path = sim.app.lib.entries[0].path.clone();
            sim.press(p1x, p1y);
            sim.idle(23); // 0.37s > 300ms 长按阈值
            sim.check("shelf_longpress_picks_up", sim.app.shelf_drag.is_some(), &format!("drag={}", sim.app.shelf_drag.is_some()));
            let steps = 8;
            for i in 1..=steps {
                let k = i as f32 / steps as f32;
                sim.move_to(p1x + (p0x - p1x) * k, p1y + (p0y - p1y) * k);
            }
            // 拖过去默认就是「合并为文件夹」：不用停留，直接松手即合并
            sim.idle(2);
            sim.check("shelf_drag_merge_default", sim.app.shelf_drag_dwell < 1.0, &format!("dwell={:.2}", sim.app.shelf_drag_dwell));
            sim.frame(Some("u24_shelf_drag_merge.png"));
            sim.release(p0x, p0y);
            sim.idle(3);
            let merged = sim.app.lib.folders.len() == 1
                && sim.app.lib.folders[0].name == "文件夹1"
                && sim.app.lib.folders[0].paths.contains(&a_path)
                && sim.app.lib.folders[0].paths.contains(&b_path);
            sim.check("shelf_drag_merge_folder", merged, &format!("folders={:?}", sim.app.lib.folders.iter().map(|f| (f.name.clone(), f.paths.len())).collect::<Vec<_>>()));
            let folders_txt = crate::settings::store_read("folders");
            let txt_ok = folders_txt.contains("文件夹1") && folders_txt.contains(&a_path.to_string_lossy().to_string());
            sim.check("shelf_folders_persisted", txt_ok, "");
            sim.frame(Some("u24b_shelf_folder_cell.png"));
            // 1b) 文件夹格长按 → 同样弹出蓝色编辑顶栏并选中文件夹
            let (fcx, fcy) = cover_c(0);
            sim.press(fcx, fcy);
            sim.idle(26);
            sim.check(
                "folder_cell_longpress_menu",
                sim.app.shelf_edit && sim.app.shelf_sel.is_empty(),
                &format!("edit={} sel={} (before release)", sim.app.shelf_edit, sim.app.shelf_sel.len()),
            );
            sim.release(fcx, fcy);
            sim.idle(2);
            sim.check(
                "folder_cell_longpress_menu_release",
                sim.app.shelf_edit && sim.app.shelf_sel.is_empty(),
                &format!("edit={} sel={}", sim.app.shelf_edit, sim.app.shelf_sel.len()),
            );
            sim.frame(Some("u24b1_folder_edit_menu.png"));
            sim.tap(28.0, 28.0);
            sim.idle(3);
            sim.check("folder_cell_edit_done", !sim.app.shelf_edit, "");
            // 1b2) 编辑态点文件夹：不把文件夹当可选中项，直接打开文件夹且共享编辑态（操作菜单不丢）
            {
                sim.app.shelf_edit = true;
                sim.app.shelf_edit_at = sim.t - 1.0;
                sim.idle(1);
                sim.tap(fcx, fcy);
                sim.idle(2);
                sim.check(
                    "folder_click_in_edit_opens",
                    matches!(sim.app.view, crate::app::View::Folder(ref n) if n == "文件夹1")
                        && sim.app.shelf_edit
                        && sim.app.folder_edit,
                    &format!("view={:?} edit={} fedit={}", sim.app.view, sim.app.shelf_edit, sim.app.folder_edit),
                );
                // 编辑态下点顶部遮罩返回主书架，保留共享的操作菜单与选中态
                sim.tap(36.0, 100.0);
                sim.idle(2);
                sim.check(
                    "folder_edit_scrim_returns_keeps_menu",
                    matches!(sim.app.view, crate::app::View::Shelf)
                        && sim.app.shelf_edit
                        && !sim.app.folder_edit,
                    &format!("view={:?} edit={} fedit={}", sim.app.view, sim.app.shelf_edit, sim.app.folder_edit),
                );
                // 点主书架 ✓ 退出编辑态
                sim.tap(28.0, 28.0);
                sim.idle(2);
                sim.app.shelf_tap_guard = 0.0;
                sim.idle(1);
            }
            // 1c) 主书架文件夹长按拖动 → 和后面的书换位（排序模式不变，顶层顺序混排生效）
            {
                // 测试夹具只有两本书（都已进文件夹）：临时塞一本假书用于验证「文件夹 ↔ 书」顶层换位
                let fake = std::path::PathBuf::from(r"C:\fake\第三本.epub");
                let mut fe = sim.app.lib.entries[0].clone();
                fe.path = fake.clone();
                fe.title = "第三本".to_string();
                sim.app.lib.entries.push(fe);
                sim.app.lib.top = vec![
                    "F:文件夹1".to_string(),
                    format!("B:{}", fake.to_string_lossy()),
                ];
                sim.idle(1);
                let sort_b = sim.app.lib.sort;
                let (bcx, bcy) = cover_c(1);
                sim.press(fcx, fcy);
                sim.idle(24);
                let picked_dir = sim.app.shelf_drag.as_ref().is_some_and(|d| d.folder.is_some());
                sim.move_to(fcx + 20.0, fcy);
                sim.move_to(bcx - 20.0, bcy);
                sim.idle(3);
                sim.frame(Some("u24a2_folder_drag_reorder.png"));
                sim.release(bcx - 20.0, bcy);
                sim.idle(3);
                let top_after: Vec<String> = sim.app.lib.top.clone();
                sim.check(
                    "shelf_folder_drag_reorder",
                    picked_dir
                        && top_after.len() == 2
                        && top_after[0].starts_with("B:")
                        && top_after[1] == "F:文件夹1"
                        && sim.app.lib.sort == sort_b
                        && sim.app.shelf_edit
                        && sim.app.shelf_sel.is_empty(),
                    &format!("picked={picked_dir} top={:?} sort={:?} edit={} sel={}", top_after.iter().map(|t| &t[..2]).collect::<Vec<_>>(), sim.app.lib.sort, sim.app.shelf_edit, sim.app.shelf_sel.len()),
                );
                // 再把文件夹（现在在第 2 格）长按拖回第 1 格 → 文件夹回到最前
                {
                    let (bcx0, bcy0) = cover_c(0);
                    let (bcx1, bcy1) = cover_c(1);
                    sim.press(bcx1, bcy1);
                    sim.idle(24);
                    sim.move_to(bcx1 - 20.0, bcy1);
                    sim.move_to(bcx0 - 20.0, bcy0);
                    sim.idle(3);
                    sim.release(bcx0 - 20.0, bcy0);
                    sim.idle(3);
                    sim.check(
                        "shelf_folder_drag_reorder_back",
                        sim.app.lib.top.first().is_some_and(|t| t == "F:文件夹1") && sim.app.shelf_edit,
                        &format!("top0={:?} edit={}", sim.app.lib.top.first(), sim.app.shelf_edit),
                    );
                }
                // 单本书拖到左上角文件夹格：目标上方停满 1 秒才触发「调整顺序」，且中途移出范围会重置计时
                {
                    let (bcx1, bcy1) = cover_c(1);
                    let (c0x, c0y) = cell_c(0);
                    let edge_x = c0x + 10.0 + g.cover_w * 0.5;
                    let edge_y = c0y + 12.0 + g.cover_h * 0.5;
                    sim.press(bcx1, bcy1);
                    sim.idle(24);
                    sim.move_to(bcx1 - 20.0, bcy1);
                    for i in 1..=8 {
                        let k = i as f32 / 8.0;
                        sim.move_to(bcx1 - 20.0 + (edge_x - (bcx1 - 20.0)) * k, bcy1 + (edge_y - bcy1) * k);
                    }
                    // 停留约 0.6s（不足 1 秒）后移出目标范围：计时必须清零重算
                    sim.idle(36);
                    let dwell_before_leave = sim.app.shelf_drag_dwell;
                    sim.move_to(bcx1, bcy1);
                    sim.idle(2);
                    let dwell_after_leave = sim.app.shelf_drag_dwell;
                    sim.check(
                        "shelf_drag_dwell_resets_on_leave",
                        dwell_before_leave > 0.5 && dwell_before_leave < 1.0 && dwell_after_leave < 0.001,
                        &format!("before={dwell_before_leave:.2} after={dwell_after_leave:.2}"),
                    );
                    // 重新停到文件夹上满 1 秒 → 切换为调整顺序（书代替文件夹占据第一格，不移入）
                    sim.move_to(bcx1 - 20.0, bcy1);
                    for i in 1..=8 {
                        let k = i as f32 / 8.0;
                        sim.move_to(bcx1 - 20.0 + (edge_x - (bcx1 - 20.0)) * k, bcy1 + (edge_y - bcy1) * k);
                    }
                    sim.idle(68);
                    sim.check("shelf_drag_reorder_dwell_ready", sim.app.shelf_drag_dwell >= 1.0, &format!("dwell={:.2}", sim.app.shelf_drag_dwell));
                    sim.frame(Some("u24a3_book_to_folder_slot.png"));
                    sim.release(edge_x, edge_y);
                    sim.idle(3);
                    let top_after: Vec<String> = sim.app.lib.top.clone();
                    sim.check(
                        "shelf_book_to_folder_replaces_slot",
                        top_after.len() == 2
                            && top_after[0].starts_with("B:")
                            && top_after[1] == "F:文件夹1"
                            && sim.app.lib.folders.len() == 1
                            && sim.app.lib.folders[0].paths.len() == 2
                            && sim.app.shelf_edit,
                        &format!(
                            "top={:?} folders={} paths={} edit={}",
                            top_after.iter().map(|t| &t[..2]).collect::<Vec<_>>(),
                            sim.app.lib.folders.len(),
                            sim.app.lib.folders.first().map(|f| f.paths.len()).unwrap_or(0),
                            sim.app.shelf_edit
                        ),
                    );
                    // 再拖回文件夹到第一格，保持后续测试的顶层形态（文件夹在第一格）
                    let (bcx0, bcy0) = cover_c(0);
                    let (bcx1, bcy1) = cover_c(1);
                    sim.press(bcx1, bcy1);
                    sim.idle(24);
                    sim.move_to(bcx1 - 20.0, bcy1);
                    sim.move_to(bcx0 - 20.0, bcy0);
                    sim.idle(2);
                    sim.release(bcx0 - 20.0, bcy0);
                    sim.idle(2);
                    // 单本书拖到文件夹格**中央**：移入文件夹（顶层少一本书，文件夹多一本）
                    let (bcx0c, bcy0c) = cover_c(0);
                    let (bcx1c, bcy1c) = cover_c(1);
                    sim.press(bcx1c, bcy1c);
                    sim.idle(24);
                    for i in 1..=8 {
                        let k = i as f32 / 8.0;
                        sim.move_to(bcx1c + (bcx0c - bcx1c) * k, bcy1c + (bcy0c - bcy1c) * k);
                    }
                    // 直接拖到文件夹中央快速松手（不足 1 秒）→ 默认就是移入文件夹，无需停留
                    sim.idle(2);
                    sim.frame(Some("u24a4_book_into_folder.png"));
                    sim.release(bcx0c, bcy0c);
                    sim.idle(3);
                    let top_after: Vec<String> = sim.app.lib.top.clone();
                    sim.check(
                        "shelf_book_drag_into_folder_center",
                        top_after.len() == 1
                            && top_after[0] == "F:文件夹1"
                            && sim.app.lib.folders.len() == 1
                            && sim.app.lib.folders[0].paths.len() == 3
                            && !sim.app.shelf_edit
                            && sim.app.shelf_drag.is_none(),
                        &format!(
                            "top={:?} folders={} paths={} edit={}",
                            top_after.iter().map(|t| &t[..2]).collect::<Vec<_>>(),
                            sim.app.lib.folders.len(),
                            sim.app.lib.folders.first().map(|f| f.paths.len()).unwrap_or(0),
                            sim.app.shelf_edit
                        ),
                    );
                    // 还原：把假书从文件夹移出并删除假条目（文件夹剩 2 本仍保留）
                    let _ = sim.app.lib.remove_from_folder("文件夹1", &fake);
                }
                // 调整顺序后仍处于编辑态：点 ✓ 退出再继续
                sim.tap(28.0, 28.0);
                sim.idle(3);
                sim.check("shelf_reorder_keeps_edit_then_done", !sim.app.shelf_edit, "");
                // 移除假书并还原顶层顺序
                sim.app.lib.entries.retain(|e| e.path != fake);
                sim.app.lib.top.retain(|t| !t.contains("第三本"));
                sim.app.lib.save_meta();
                sim.idle(1);
            }
            // 2) 文件夹格：点一下进入文件夹页（顶部压暗透出书架 + 居中文件夹名 + #F3F2EE 内容区）
            let base_px = sim.px_at(6.0, 6.0);
            sim.tap(fcx, fcy);
            sim.idle(3);
            sim.check(
                "folder_page_opens",
                matches!(sim.app.view, crate::app::View::Folder(ref n) if n == "文件夹1"),
                &format!("view={:?}", sim.app.view),
            );
            sim.frame(Some("u24c_folder_page.png"));
            {
                // 内容区从屏幕 20% 处开始（占 80% 高）：f_top+4 处应是浅色内容区底色而非上方暗色遮罩
                let (r, g, b, _) = sim.px_at(205.0, f_top + 4.0);
                sim.check(
                    "folder_content_starts_at_80pct",
                    r.abs_diff(0xF3) <= 3 && g.abs_diff(0xF2) <= 3 && b.abs_diff(0xEE) <= 3,
                    &format!("px=({r},{g},{b}) at y={:.1}", f_top + 4.0),
                );
            }
            {
                // 文件夹页上方整块（含原先透明的 20%）都铺 70% 黑色遮罩：原像素 × 0.3
                let (r0, g0, b0, _) = sim.px_at(6.0, 6.0);
                let (r1, g1, b1, _) = sim.px_at(6.0, 30.0);
                let near70 = |a: u8, base: u8| {
                    (a as i32 - (base as f32 * 0.3).round() as i32).abs() <= 8
                };
                sim.check(
                    "folder_mask_covers_top_70",
                    near70(r0, base_px.0) && near70(g0, base_px.1) && near70(b0, base_px.2)
                        && near70(r1, base_px.0) && near70(g1, base_px.1) && near70(b1, base_px.2),
                    &format!("base={base_px:?} top=({r0},{g0},{b0}) title=({r1},{g1},{b1})"),
                );
            }
            {
                let fs: Vec<_> = sim.app.lib.folder_entries_sorted("文件夹1").iter().map(|e| e.path.clone()).collect();
                let exp: Vec<_> = sim.app.lib.entries.iter().filter(|e| fs.contains(&e.path)).map(|e| e.path.clone()).collect();
                sim.check("folder_sorted_follows_main", fs == exp && !fs.is_empty(), &format!("folder={} main={} sort={:?}", fs.len(), exp.len(), sim.app.lib.sort));
            }
            // 2b) 文件夹页独立过伸：下拉 → folder_over 生效、主书架 shelf_over 不受影响
            sim.drag_steps(206.0, f_top + 26.0, 206.0, f_top + 166.0, 8);
            let fo = sim.app.folder_over;
            sim.check("folder_overstretch_independent", fo > 1.0 && sim.app.shelf_over < 0.01, &format!("folder_over={fo:.1} shelf_over={:.2}", sim.app.shelf_over));
            sim.frame(Some("u24c1_folder_over.png"));
            sim.release(206.0, f_top + 166.0);
            sim.idle(24);
            sim.check("folder_overstretch_rebounds", sim.app.folder_over.abs() < 1.0 && sim.app.shelf_over < 0.01, &format!("folder_over={:.2}", sim.app.folder_over));
            // 2c) 点文件夹名 → 重命名（输入框 + 回车）
            sim.tap(206.0, f_name_y);
            sim.idle(2);
            sim.check("folder_name_opens_rename", sim.app.folder_rename.is_some(), "");
            // 点输入框右侧的 × 清空，再输入新名字
            sim.tap(308.0, f_name_y);
            sim.idle(2);
            let cleared = sim.app.folder_rename.as_ref().map(|(_, e)| e.buf.is_empty()).unwrap_or(false);
            sim.check("folder_rename_clear_btn", cleared, "");
            sim.frame(Some("u24c1a_folder_renaming_covers.png"));
            // IME 组合期：拼音 preedit 只显示、不写入 buf，也不误触发改名提交
            sim.app.input.preedit = "xinmingzi".to_string();
            sim.frame(Some("u24c1a2_folder_renaming_preedit.png"));
            let pinyin_safe = sim.app.folder_rename.as_ref()
                .map(|(_, e)| e.buf.is_empty())
                .unwrap_or(false) && sim.app.folder_rename.is_some();
            sim.check("folder_rename_ime_preedit", pinyin_safe, "");
            sim.app.input.preedit.clear();
            sim.app.input.push_text("新名字");
            sim.frame(Some("u24c1b_folder_renaming_typed.png"));
            // 长按输入框 0.45s → 默认全选并弹出「复制」浮窗
            let inp_x = 206.0 - 236.0 * 0.5;
            let inp_bottom = f_name_y + 18.0;
            sim.press(inp_x + 40.0, f_name_y);
            sim.idle(30);
            let held_sel = sim.app.folder_rename.as_ref().and_then(|(_, e)| e.sel)
                .is_some_and(|(a, b)| a == 0 && b == "新名字".len());
            sim.check("rename_longpress_select_all", held_sel && sim.app.text_sel_menu.is_some(), &format!("sel={:?} menu={}", sim.app.folder_rename.as_ref().and_then(|(_, e)| e.sel), sim.app.text_sel_menu.is_some()));
            sim.release(inp_x + 40.0, f_name_y);
            sim.idle(1);
            // 拖动右端选区柄缩小范围：复制文本随之同步，且浮窗只有「复制」无「全选」
            let bx = inp_x + 10.0 + 16.0 * 3.0;
            let hy = inp_bottom - 5.0;
            sim.press(bx, hy);
            sim.move_to(inp_x + 10.0 + 16.0, hy);
            let shrunk = sim.app.folder_rename.as_ref().and_then(|(_, e)| e.sel)
                .is_some_and(|(a, b)| a == 0 && b > 0 && b < "新名字".len());
            let menu_synced = sim.app.text_sel_menu.as_ref().is_some_and(|(t, _, _, _)| t.len() < "新名字".len());
            sim.check("rename_sel_handle_drag", shrunk && menu_synced, &format!("sel={:?} menu={:?}", sim.app.folder_rename.as_ref().and_then(|(_, e)| e.sel), sim.app.text_sel_menu.as_ref().map(|t| &t.0)));
            sim.release(inp_x + 10.0 + 16.0, hy);
            sim.app.text_sel_menu = None;
            if let Some((_, e)) = sim.app.folder_rename.as_mut() { e.sel = None; e.sel_drag = None; }
            sim.frame(None);
            sim.frame(None);
            sim.app.input.push_key(crate::ui::Key::Enter);
            sim.frame(None);
            sim.frame(None);
            let renamed = matches!(sim.app.view, crate::app::View::Folder(ref n) if n == "新名字") && sim.app.lib.folders.iter().any(|f| f.name == "新名字");
            sim.check("folder_rename_commit", renamed, &format!("view={:?}", sim.app.view));
            sim.frame(Some("u24c2_folder_renamed.png"));
            // 2d) 文件夹内长按 → 弹出编辑顶栏；点完成退出
            let fy = f_top + 2.0 + 12.0 + g.cover_h * 0.5;
            sim.press(fcx, fy);
            sim.idle(26);
            sim.release(fcx, fy);
            sim.idle(2);
            sim.check("folder_longpress_edit_bar", sim.app.folder_edit && !sim.app.shelf_sel.is_empty(), &format!("edit={} sel={}", sim.app.folder_edit, sim.app.shelf_sel.len()));
            sim.frame(Some("u24c3_folder_edit.png"));
            sim.tap(28.0, 28.0);
            sim.idle(3);
            sim.check("folder_edit_done", !sim.app.folder_edit, "");
            // 2e) 文件夹内拖拽换位（挤出位置）
            let fp0_first = sim.app.lib.folder_entries_sorted("新名字").first().map(|e| e.path.clone());
            let fcell = |i: usize| -> (f32, f32) {
                let col = i % g.cols;
                let row = i / g.cols;
                (
                    2.0 + col as f32 * (g.cell_w + 2.0) + g.cell_w * 0.5,
                    f_top + 2.0 + row as f32 * (g.cell_h + 2.0) + g.cell_h * 0.5,
                )
            };
            let (g1x, g1y) = fcell(1);
            let (g0x, g0y) = fcell(0);
            let sort_before_folder_drag = sim.app.lib.sort;
            sim.press(g1x, g1y);
            sim.idle(23);
            let picked_f = sim.app.shelf_drag.is_some();
            for i in 1..=8 {
                let k = i as f32 / 8.0;
                sim.move_to(g1x + (g0x - g1x) * k, g1y + (g0y - g1y) * k);
            }
            sim.frame(Some("u24c4_folder_drag_reorder.png"));
            sim.release(g0x, g0y);
            sim.idle(3);
            let fp0_after = sim.app.lib.folder_entries_sorted("新名字").first().map(|e| e.path.clone());
            let fcustom = sim.app.lib.folders.iter().find(|f| f.name == "新名字").map(|f| f.custom).unwrap_or(false);
            sim.check("folder_drag_reorder", picked_f && fp0_after.is_some() && fp0_after != fp0_first, &format!("picked={picked_f} first={:?}", fp0_after.as_ref().and_then(|p| p.file_name().map(|s| s.to_string_lossy().to_string()))));
            sim.check(
                "folder_drag_keeps_sort_mode",
                sim.app.lib.sort == sort_before_folder_drag && fcustom,
                &format!("sort={:?} before={:?} custom={fcustom}", sim.app.lib.sort, sort_before_folder_drag),
            );
            sim.check(
                "folder_drag_keeps_selection",
                sim.app.folder_edit && !sim.app.shelf_sel.is_empty(),
                &format!("edit={} sel={}", sim.app.folder_edit, sim.app.shelf_sel.len()),
            );
            // 2e2) 慢速多步拖拽（每帧位移不足 12dp，累计超过阈值）也要能 2 号位拖回 1 号位
            {
                let fp0_before_slow = sim.app.lib.folder_entries_sorted("新名字").first().map(|e| e.path.clone());
                let (s1x, s1y) = fcell(1);
                let (s0x, s0y) = fcell(0);
                sim.press(s1x, s1y);
                sim.idle(23);
                let picked_slow = sim.app.shelf_drag.is_some();
                for i in 1..=18 {
                    let k = i as f32 / 18.0;
                    sim.move_to(s1x + (s0x - s1x) * k, s1y + (s0y - s1y) * k);
                }
                sim.release(s0x, s0y);
                sim.idle(3);
                let fp0_after_slow = sim.app.lib.folder_entries_sorted("新名字").first().map(|e| e.path.clone());
                sim.check(
                    "folder_slow_drag_reorder_2_to_1",
                    picked_slow && fp0_before_slow.is_some() && fp0_after_slow == fp0_first,
                    &format!(
                        "picked={picked_slow} before={:?} after={:?}",
                        fp0_before_slow.as_ref().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().to_string()),
                        fp0_after_slow.as_ref().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().to_string())
                    ),
                );
            }
            // 调整顺序后保持选中：点 ✓ 退出编辑再继续
            sim.tap(28.0, 28.0);
            sim.idle(3);
            // 2f) 点文件夹外（顶部暗色区非名字处）→ 回书架，无返回箭头
            sim.tap(36.0, 30.0);
            sim.idle(3);
            sim.check("folder_outer_tap_back", matches!(sim.app.view, crate::app::View::Shelf), &format!("view={:?}", sim.app.view));
            // 退回书架后的 0.38s 抖动保护：立刻再点文件夹应被忽略，稍等后才能进入
            sim.tap(fcx, fcy);
            sim.idle(2);
            sim.check(
                "shelf_return_guard_blocks_fast_tap",
                matches!(sim.app.view, crate::app::View::Shelf),
                &format!("view={:?}", sim.app.view),
            );
            sim.idle(26);
            // 重新进入文件夹（改名后）
            sim.tap(fcx, fcy);
            sim.idle(3);
            sim.check("folder_page_reopen_renamed", matches!(sim.app.view, crate::app::View::Folder(ref n) if n == "新名字"), &format!("view={:?}", sim.app.view));
            // 3) 文件夹页点书 → 打开阅读（内容区从浮层标题条下方开始，格子几何与书架相同）
            sim.tap(fcx, f_top + 2.0 + 12.0 + g.cover_h * 0.5);
            sim.idle(6);
            sim.check("folder_page_tap_opens_book", sim.app.reading && sim.app.reader.is_some(), &format!("reading={}", sim.app.reading));
            sim.frame(Some("u24d_folder_open_book.png"));
            // 4) 返回键：阅读返回必须先直接回主书架（而不是停在文件夹浮层），再从文件夹按返回同样回主书架
            if sim.app.reading {
                let rr_close = sim.app.redraw_requests.get();
                sim.app.close_book();
                sim.idle(2);
                sim.check(
                    "close_book_returns_main_shelf",
                    matches!(sim.app.view, crate::app::View::Shelf)
                        && !sim.app.folder_edit
                        && sim.app.folder_bg.is_none()
                        && sim.app.folder_frame.is_none()
                        && sim.app.progress_dirty_at.is_some()
                        && sim.app.redraw_requests.get() > rr_close,
                    &format!("view={:?} folder_edit={} bg={} redraws={}", sim.app.view, sim.app.folder_edit, sim.app.folder_bg.is_some(), sim.app.redraw_requests.get() - rr_close),
                );
                sim.app.view = crate::app::View::Folder("新名字".to_string());
                sim.idle(2);
                sim.app.input.back = true;
                sim.frame(None);
                sim.idle(2);
                sim.check("folder_back_to_shelf", matches!(sim.app.view, crate::app::View::Shelf), &format!("view={:?}", sim.app.view));
            }
            // 4b) 顶栏文件夹图标「移动到」：新文件夹 / 主书架 / 拖出文件夹 / 详情缓存与防误触
            {
                sim.app.view = crate::app::View::Shelf;
                sim.app.shelf_edit = false;
                sim.app.folder_edit = false;
                sim.app.shelf_sel.clear();
                sim.app.folder_frame = None;
                sim.app.shelf_tap_guard = 0.0; // 测试直接切视图，清掉防误触计时
                sim.idle(2);
                // 进入「新名字」（还剩 2 本）
                sim.tap(fcx, fcy);
                sim.idle(3);
                sim.check("moveto_open_folder", matches!(sim.app.view, crate::app::View::Folder(ref n) if n == "新名字"), &format!("view={:?}", sim.app.view));
                let fy2 = f_top + 2.0 + 12.0 + g.cover_h * 0.5;
                sim.press(fcx, fy2);
                sim.idle(26);
                sim.release(fcx, fy2);
                sim.idle(2);
                let sel_p = sim.app.shelf_sel.iter().next().cloned();
                sim.check("moveto_longpress_select", sim.app.folder_edit && sel_p.is_some(), &format!("edit={} sel={}", sim.app.folder_edit, sim.app.shelf_sel.len()));
                // 点编辑顶栏中间的文件夹图标（x=w-4-48-24=336）→ 移动到
                sim.tap(336.0, 28.0);
                sim.idle(3);
                sim.check(
                    "moveto_opens",
                    matches!(sim.app.view, crate::app::View::MoveTo) && sim.app.move_back_folder.as_deref() == Some("新名字"),
                    &format!("view={:?} back={:?}", sim.app.view, sim.app.move_back_folder),
                );
                sim.frame(Some("u24e_moveto.png"));
                // 选「新建文件夹」行（第 3 行：主书架 / 新名字 / 新建文件夹）
                sim.tap(206.0, 56.0 + 12.0 + 62.0 * 2.0 + 31.0);
                sim.idle(3);
                let newf = sim.app.lib.folders.iter().find(|f| f.name == "文件夹1").cloned();
                let moved_ok = sel_p.as_ref().is_some_and(|p| newf.as_ref().is_some_and(|f| f.paths.contains(p)));
                sim.check(
                    "moveto_new_folder",
                    matches!(sim.app.view, crate::app::View::Shelf) && moved_ok && !sim.app.shelf_edit,
                    &format!("view={:?} folders={:?}", sim.app.view, sim.app.lib.folders.iter().map(|f| (f.name.clone(), f.paths.len())).collect::<Vec<_>>()),
                );
                // 新文件夹建好时，原「新名字」只剩 1 本 → 应自动解除分组：
                // 剩余那本回到主书架并顶替原文件夹槽位（第一格），不留在文件夹里。
                let rem_p = sel_p.as_ref().and_then(|sp| {
                    sim.app.lib.entries.iter().find(|e| e.path != *sp).map(|e| e.path.clone())
                });
                let old_gone = !sim.app.lib.folders.iter().any(|f| f.name == "新名字");
                let rem_on_main = rem_p.as_ref().is_some_and(|p| sim.app.lib.folder_of_book(p).is_none());
                let rem_slot = rem_p.as_ref().is_some_and(|p| {
                    sim.app.lib.top.first().is_some_and(|t| *t == format!("B:{}", p.to_string_lossy()))
                });
                sim.check(
                    "folder_auto_dissolve_on_moveout",
                    old_gone && rem_on_main && rem_slot && sim.app.lib.folders.len() == 1,
                    &format!(
                        "old_gone={old_gone} rem_main={rem_on_main} rem_slot={rem_slot} folders={:?}",
                        sim.app.lib.folders.iter().map(|f| (f.name.clone(), f.paths.len())).collect::<Vec<_>>()
                    ),
                );
                // 再进「文件夹1」（1 本）→ 编辑 → 移动到「主书架」行 → 该文件夹变空消失
                let (f1x, f1y) = cover_c(1);
                sim.tap(f1x, f1y);
                sim.idle(3);
                sim.press(fcx, fy2);
                sim.idle(26);
                sim.release(fcx, fy2);
                sim.idle(2);
                let left_p = sim.app.shelf_sel.iter().next().cloned();
                sim.tap(336.0, 28.0);
                sim.idle(3);
                sim.tap(206.0, 56.0 + 12.0 + 31.0);
                sim.idle(3);
                let back_main = left_p.as_ref().is_some_and(|p| sim.app.lib.folder_of_book(p).is_none());
                let all_gone = sim.app.lib.folders.is_empty();
                sim.check(
                    "moveto_main_shelf",
                    matches!(sim.app.view, crate::app::View::Shelf) && back_main && all_gone,
                    &format!("view={:?} back={back_main} gone={all_gone} folders={:?}", sim.app.view, sim.app.lib.folders.iter().map(|f| f.name.clone()).collect::<Vec<_>>()),
                );
                // 用两本书新建文件夹 → 进文件夹页 → 长按拖一本到顶部暗色区松手：
                // 文件夹只剩 1 本，应自动解散并直接退回主书架；移出的书排最前，剩余那本顶替原文件夹槽位。
                let b0 = sim.app.lib.entries[0].path.clone();
                let b1 = sim.app.lib.entries[1].path.clone();
                let drag_fname = sim.app.lib.create_folder_from(&[b0, b1]).unwrap_or_default();
                sim.app.view = crate::app::View::Shelf;
                sim.app.shelf_edit = false;
                sim.app.folder_edit = false;
                sim.app.shelf_sel.clear();
                sim.app.folder_frame = None;
                sim.app.shelf_tap_guard = 0.0;
                sim.idle(2);
                sim.tap(fcx, fcy);
                sim.idle(3);
                sim.check(
                    "dragout_folder_open",
                    matches!(sim.app.view, crate::app::View::Folder(ref n) if n == &drag_fname),
                    &format!("view={:?} name={drag_fname}", sim.app.view),
                );
                let drag_book = sim.app.lib.folder_entries_sorted(&drag_fname).first().map(|e| e.path.clone());
                let remain_book = sim.app.lib.folder_entries_sorted(&drag_fname).get(1).map(|e| e.path.clone());
                sim.press(fcx, fy2);
                sim.idle(26);
                let picked_out = sim.app.shelf_drag.is_some();
                for i in 1..=8 {
                    let k = i as f32 / 8.0;
                    sim.move_to(fcx, fy2 + (38.0 - fy2) * k);
                }
                sim.frame(Some("u24f_drag_out_folder.png"));
                sim.release(fcx, 38.0);
                sim.idle(3);
                let out_ok = drag_book.as_ref().is_some_and(|p| sim.app.lib.folder_of_book(p).is_none());
                let out_front = drag_book.as_ref().is_some_and(|p| {
                    let tok = format!("B:{}", p.to_string_lossy());
                    sim.app.lib.top.first().is_some_and(|t| *t == tok)
                });
                let remain_ok = remain_book.as_ref().is_some_and(|p| {
                    let tok = format!("B:{}", p.to_string_lossy());
                    sim.app.lib.folder_of_book(p).is_none()
                        && sim.app.lib.top.get(1).is_some_and(|t| *t == tok)
                });
                let auto_back = matches!(sim.app.view, crate::app::View::Shelf) && !sim.app.folder_edit && sim.app.shelf_tap_guard > sim.app.time;
                let picked_sel = sim.app.shelf_edit
                    && drag_book.as_ref().is_some_and(|p| sim.app.shelf_sel.len() == 1 && sim.app.shelf_sel.contains(p));
                sim.check(
                    "folder_drag_out_auto_dissolves",
                    picked_out && out_ok && out_front && remain_ok && sim.app.lib.folders.is_empty() && auto_back && picked_sel,
                    &format!(
                        "picked={picked_out} out={out_ok} front={out_front} remain={remain_ok} folders={} view={:?} guard={:.2} sel_ok={picked_sel}",
                        sim.app.lib.folders.len(), sim.app.view, sim.app.shelf_tap_guard - sim.app.time
                    ),
                );
                // 回到主书架：长按选书 → 详情（背景快照 + 元信息缓存）→ 点空白关闭不误触书格
                sim.app.view = crate::app::View::Shelf;
                sim.app.shelf_edit = false;
                sim.app.shelf_sel.clear();
                sim.app.shelf_tap_guard = 0.0; // 测试直接切视图，清掉防误触计时
                sim.idle(2);
                let (b0x, b0y) = cover_c(0);
                sim.press(b0x, b0y);
                sim.idle(26);
                sim.release(b0x, b0y);
                sim.idle(2);
                let sel_before: Vec<std::path::PathBuf> = sim.app.shelf_sel.iter().cloned().collect();
                sim.tap(288.0, 28.0);
                sim.idle(4);
                sim.check(
                    "detail_opens_cached",
                    matches!(sim.app.view, crate::app::View::Detail(_)) && sim.app.detail_bg.is_some() && !sim.app.detail_meta.is_empty(),
                    &format!("view={:?} bg={} meta={}", sim.app.view, sim.app.detail_bg.is_some(), sim.app.detail_meta.len()),
                );
                // 点空白关闭：松手当帧就应直接画出主书架（不再停留在空白白卡片上等下一帧），且不误触书格
                sim.press(10.0, 10.0);
                sim.release(10.0, 10.0);
                let close_px = sim.px_at(6.0, 6.0);
                let close_view_shelf = matches!(sim.app.view, crate::app::View::Shelf);
                sim.idle(2);
                let settled_px = sim.px_at(6.0, 6.0);
                let sel_after: Vec<std::path::PathBuf> = sim.app.shelf_sel.iter().cloned().collect();
                sim.check(
                    "detail_close_frame_draws_shelf",
                    close_view_shelf && close_px == settled_px,
                    &format!("shelf={close_view_shelf} close={close_px:?} settled={settled_px:?}"),
                );
                sim.check(
                    "detail_close_no_misclick",
                    matches!(sim.app.view, crate::app::View::Shelf) && sim.app.shelf_edit && sel_after == sel_before && sim.app.detail_bg.is_none(),
                    &format!("view={:?} edit={} sel={}->{} bg={}", sim.app.view, sim.app.shelf_edit, sel_before.len(), sel_after.len(), sim.app.detail_bg.is_some()),
                );
                sim.tap(28.0, 28.0);
                sim.idle(2);
            }
            // 4c) 文件夹里还有 3 本时拖出一本：文件夹保留，但仍直接返回主书架并选中刚移出的书
            {
                let fake = std::path::PathBuf::from(r"C:\fake\拖出第三本.epub");
                let mut fe = sim.app.lib.entries[0].clone();
                fe.path = fake.clone();
                fe.title = "拖出第三本".to_string();
                sim.app.lib.entries.push(fe);
                let b0 = sim.app.lib.entries[0].path.clone();
                let b1 = sim.app.lib.entries[1].path.clone();
                let keep_f = sim.app.lib.create_folder_from(&[b0, b1, fake.clone()]).unwrap_or_default();
                sim.app.view = crate::app::View::Shelf;
                sim.app.shelf_edit = false;
                sim.app.folder_edit = false;
                sim.app.shelf_sel.clear();
                sim.app.shelf_tap_guard = 0.0;
                sim.app.shelf_scroll = 0.0;
                sim.app.shelf_scroll_target = 0.0;
                sim.idle(2);
                sim.tap(fcx, fcy);
                sim.idle(3);
                let opened = matches!(sim.app.view, crate::app::View::Folder(ref n) if n == &keep_f);
                let moved = sim.app.lib.folder_entries_sorted(&keep_f).first().map(|e| e.path.clone());
                let fy3 = f_top + 2.0 + 12.0 + g.cover_h * 0.5;
                sim.press(fcx, fy3);
                sim.idle(26);
                for i in 1..=8 {
                    let k = i as f32 / 8.0;
                    sim.move_to(fcx, fy3 + (38.0 - fy3) * k);
                }
                sim.release(fcx, 38.0);
                sim.idle(3);
                let back_shelf = matches!(sim.app.view, crate::app::View::Shelf)
                    && !sim.app.folder_edit
                    && sim.app.shelf_tap_guard > sim.app.time;
                let only_moved_selected = sim.app.shelf_edit
                    && moved.as_ref().is_some_and(|p| {
                        sim.app.shelf_sel.len() == 1
                            && sim.app.shelf_sel.contains(p)
                            && sim.app.lib.folder_of_book(p).is_none()
                            && sim.app.lib.top.first().is_some_and(|t| *t == format!("B:{}", p.to_string_lossy()))
                    });
                let folder_kept = sim.app.lib.folders.iter().any(|f| f.name == keep_f && f.paths.len() == 2);
                sim.check(
                    "folder_drag_out_returns_shelf_selects_book",
                    opened && back_shelf && only_moved_selected && folder_kept,
                    &format!(
                        "opened={opened} back={back_shelf} sel={} edit={} folders={:?}",
                        only_moved_selected,
                        sim.app.shelf_edit,
                        sim.app.lib.folders.iter().map(|f| (f.name.clone(), f.paths.len())).collect::<Vec<_>>()
                    ),
                );
                sim.app.lib.entries.retain(|e| e.path != fake);
                sim.app.shelf_edit = false;
                sim.app.shelf_sel.clear();
            }
            // 5) 还原：清空文件夹并按最近阅读重排
            crate::settings::store_clear("folders");
            sim.app.lib.folders.clear();
            sim.app.lib.set_sort(crate::library::SortMode::Recent);
            sim.app.shelf_scroll = 0.0;
        sim.app.shelf_scroll_target = 0.0;
            sim.app.shelf_press = None;
            sim.app.shelf_drag = None;
            sim.app.shelf_tap_guard = 0.0;
            sim.idle(2);
            // 5b) 长按后手指轻抖 4px 再松手：仍应进入编辑态并弹出顶栏（不再被误判为拖拽）
            {
                let (q0x, q0y) = cover_c(0);
                let q0_path = sim.app.lib.entries[0].path.clone();
                sim.press(q0x, q0y);
                sim.idle(24);
                sim.move_to(q0x + 4.0, q0y + 2.0);
                sim.release(q0x + 4.0, q0y + 2.0);
                sim.idle(2);
                sim.check(
                    "shelf_longpress_jitter_edit",
                    sim.app.shelf_edit && sim.app.shelf_sel.contains(&q0_path),
                    &format!("edit={} sel={}", sim.app.shelf_edit, sim.app.shelf_sel.len()),
                );
                if sim.app.shelf_edit {
                    sim.tap(28.0, 28.0);
                    sim.idle(2);
                }
            }
            // 6) 拖拽换位：长按书 1 拖到书 0 封面正中央，停满 1 秒触发「调整顺序」再松手（快速松手默认合并）
            let n2 = sim.app.lib.entries.len();
            if n2 >= 2 {
                let sort_before_shelf_drag = sim.app.lib.sort;
                let (a0, b0) = (sim.app.lib.entries[0].path.clone(), sim.app.lib.entries[1].path.clone());
                let (p1x, p1y) = cover_c(1);
                let (p0x, p0y) = cover_c(0);
                let edge_x = p0x;
                let edge_y = p0y;
                sim.press(p1x, p1y);
                sim.idle(23);
                let picked = sim.app.shelf_drag.is_some();
                for i in 1..=8 {
                    let k = i as f32 / 8.0;
                    sim.move_to(p1x + (edge_x - p1x) * k, p1y + (edge_y - p1y) * k);
                }
                sim.idle(68);
                sim.release(edge_x, edge_y);
                sim.idle(3);
                let swapped = picked && sim.app.lib.entries[0].path == b0 && sim.app.lib.entries[1].path == a0;
                sim.check("shelf_drag_reorder", swapped, &format!("picked={picked} e0={:?}", sim.app.lib.entries.first().map(|e| e.title.clone())));
                sim.check(
                    "shelf_drag_keeps_sort_mode",
                    sim.app.lib.sort == sort_before_shelf_drag && sim.app.lib.custom,
                    &format!("sort={:?} before={:?} custom={}", sim.app.lib.sort, sort_before_shelf_drag, sim.app.lib.custom),
                );
                // 再拖回原序
                let (p1x, p1y) = cover_c(1);
                let edge_x2 = p0x;
                sim.press(p1x, p1y);
                sim.idle(23);
                for i in 1..=8 {
                    let k = i as f32 / 8.0;
                    sim.move_to(p1x + (edge_x2 - p1x) * k, p1y + (edge_y - p1y) * k);
                }
                sim.idle(68);
                sim.release(edge_x2, edge_y);
                sim.idle(3);
                sim.check(
                    "shelf_drag_reorder_back",
                    sim.app.lib.entries[0].path == a0 && sim.app.lib.entries[1].path == b0,
                    "",
                );
                sim.check(
                    "shelf_drag_keeps_selection",
                    sim.app.shelf_edit && !sim.app.shelf_sel.is_empty(),
                    &format!("edit={} sel={}", sim.app.shelf_edit, sim.app.shelf_sel.len()),
                );
                sim.tap(28.0, 28.0);
                sim.idle(2);
            }
            // 7) 最近阅读排序：读一本书后主书架立刻重排；文件夹按内部最近阅读参与顶层排序，
            //    且文件夹内也按最近阅读排（读完后清掉叠加的手动顺序）。
            let n3 = sim.app.lib.entries.len();
            if n3 >= 2 {
                let p0 = sim.app.lib.entries[0].path.clone();
                let p1 = sim.app.lib.entries[1].path.clone();
                crate::settings::store_clear("folders");
                sim.app.lib.folders.clear();
                sim.app.lib.set_sort(crate::library::SortMode::Recent);
                let fname = sim.app.lib.create_folder_from(&[p1.clone()]).unwrap_or_default();
                // 模拟两本书旧的最近阅读时间：文件夹里的 p1 更新，散书 p0 较旧
                for e in &mut sim.app.lib.entries {
                    if e.path == p0 { e.last = 100; }
                    if e.path == p1 { e.last = 200; }
                }
                if let Some(f) = sim.app.lib.folders.iter_mut().find(|f| f.name == fname) {
                    f.custom = true; // 手动顺序应让位于新一次阅读
                }
                sim.app.lib.rebuild_recent_top();
                let top1 = sim.app.lib.top.clone();
                let folder_first = top1.first().is_some_and(|t| t.starts_with("F:"))
                    && top1.get(1).is_some_and(|t| *t == format!("B:{}", p0.to_string_lossy()));
                // 读散书 p0（较旧）→ 立刻跑到最前，文件夹排到后面
                sim.app.lib.touch_open(&p0);
                let top2 = sim.app.lib.top.clone();
                let book_first = top2.first().is_some_and(|t| *t == format!("B:{}", p0.to_string_lossy()))
                    && top2.get(1).is_some_and(|t| t.starts_with("F:"));
                sim.check(
                    "recent_sort_main_immediate",
                    folder_first && book_first && !sim.app.lib.custom,
                    &format!("folder_first={folder_first} book_first={book_first} top={:?}", top2.iter().map(|t| &t[..2]).collect::<Vec<_>>()),
                );
                // 再把 p0 调旧、读文件夹内的 p1 → 文件夹整体回到最前，文件夹内也立刻重排
                for e in &mut sim.app.lib.entries {
                    if e.path == p0 { e.last = 10; }
                }
                if let Some(f) = sim.app.lib.folders.iter_mut().find(|f| f.name == fname) {
                    f.custom = true;
                }
                sim.app.lib.touch_open(&p1);
                let top3 = sim.app.lib.top.clone();
                let f = sim.app.lib.folders.iter().find(|f| f.name == fname);
                let first_in_folder = sim.app.lib.folder_entries_sorted(&fname).first().map(|e| e.path.clone());
                sim.check(
                    "recent_sort_folder_participates",
                    top3.first().is_some_and(|t| *t == format!("F:{fname}"))
                        && f.is_some_and(|f| !f.custom)
                        && first_in_folder.as_ref() == Some(&p1),
                    &format!(
                        "top0={:?} folder_custom={:?} first_in={:?}",
                        top3.first(),
                        f.map(|f| f.custom),
                        first_in_folder.as_ref().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().to_string())
                    ),
                );
                crate::settings::store_clear("folders");
                sim.app.lib.folders.clear();
                sim.app.lib.set_sort(crate::library::SortMode::Recent);
            }
            sim.app.lib.set_sort(crate::library::SortMode::Recent);
            sim.idle(1);
        }
    }

    // ---------------- 长按图片放大（旧 egui 滚轮/拖动/工具栏 1:1 回归） ----------------
    {
        sim.app.view = crate::app::View::Shelf;
        sim.app.shelf_tab = 0;
        sim.app.shelf_tap_guard = 0.0;
        let p = sim
            .app
            .lib
            .entries
            .iter()
            .find(|e| e.title.contains("混合"))
            .or_else(|| sim.app.lib.entries.first())
            .map(|e| e.path.clone());
        if let Some(p) = p {
            sim.app.open_path(&p);
            sim.app.toast = None;
            sim.idle(3);
            if let Some(r) = sim.app.reader.as_mut() {
                // 混合测试用：第 5 章 Section0006 是 3 张插图的彩页
                r.load_chapter(5);
                r.relayout(None);
                r.snap_to_page();
                for _ in 0..600 {
                    if !r.pages_pending() {
                        break;
                    }
                    let _ = r.book_page();
                }
            }
            sim.app.canvas_key = None;
            sim.app.canvas = None;
            sim.app.canvas_missing = None;
            sim.idle(8);
            let mut img_pt: Option<(f32, f32)> = None;
            if let Some(r) = sim.app.reader.as_ref() {
                let z = sim.app.settings.ui_scale.clamp(0.5, 3.0);
                'find_img: for line in &r.layout.lines {
                    for c in &line.cells {
                        let is_img = c
                            .r#box
                            .as_ref()
                            .is_some_and(|b| matches!(b.kind, crate::layout::BoxKind::Image));
                        if !is_img || c.width <= 8.0 {
                            continue;
                        }
                        let cx = (c.x + c.width * 0.5) / z;
                        let cy = ((c.top + c.bottom) * 0.5 - r.scroll) / z;
                        if cy > 100.0 && cy < 800.0 && cx > 20.0 && cx < 392.0 {
                            img_pt = Some((cx, cy));
                            break 'find_img;
                        }
                    }
                }
            }
            sim.check("zoom_image_found", img_pt.is_some(), &format!("pt={img_pt:?}"));
            if let Some((ix, iy)) = img_pt {
                sim.press(ix, iy);
                sim.idle(2);
                // 按住不动时必须主动补帧，否则静止期间没有输入事件、长按计时永远到不了 0.40s
                let hold_frames = sim.app.needs_frame() && sim.app.press.is_some();
                sim.check("image_longpress_needs_frames", hold_frames, &format!("needs={} press={}", sim.app.needs_frame(), sim.app.press.is_some()));
                sim.idle(27); // > 0.40s
                sim.check("image_longpress_opens_zoom", sim.app.zoom.is_some(), &format!("zoom={}", sim.app.zoom.is_some()));
                sim.frame(Some("u25_zoom_overlay.png"));
                sim.release(ix, iy);
                sim.idle(1);
                if let Some(z) = sim.app.zoom.as_ref() {
                    let s0 = z.scale;
                    let unit = 1.0 / sim.s();
                    sim.check("zoom_toolbar_shown", z.bar_shown, &format!("scale={s0:.3} unit={unit:.3} fit={}", z.fit));
                    let by = 892.0 - 26.0;
                    // 悬停滚轮缩放（上滚放大；与旧 egui 同口径）
                    sim.move_to(206.0, 430.0);
                    sim.app.input.scroll(-120.0);
                    sim.idle(1);
                    let sw1 = sim.app.zoom.as_ref().map(|z| z.scale).unwrap_or(0.0);
                    sim.check("zoom_wheel_in", sw1 > s0 * 1.03, &format!("{s0:.3}->{sw1:.3}"));
                    sim.tap(193.0, by); // 适配窗口，回到初始适配倍率再测按钮
                    sim.idle(1);
                    let s0 = sim.app.zoom.as_ref().map(|z| z.scale).unwrap_or(s0);
                    // 工具条：－ / ＋ / 原尺寸 / 适配窗口 / 百分比 / 关闭
                    sim.tap(69.0, by); // ＋
                    sim.idle(1);
                    let s1 = sim.app.zoom.as_ref().map(|z| z.scale).unwrap_or(0.0);
                    sim.check("zoom_plus_10pct", s1 > s0 + 1e-4, &format!("{s0:.3}->{s1:.3}"));
                    sim.tap(31.0, by); // －
                    sim.idle(1);
                    let s2 = sim.app.zoom.as_ref().map(|z| z.scale).unwrap_or(0.0);
                    sim.check("zoom_minus_10pct", (s2 - s0).abs() < 1e-3, &format!("s1={s1:.3} s2={s2:.3} s0={s0:.3}"));
                    sim.tap(121.0, by); // 原尺寸：物理像素 1:1
                    sim.idle(1);
                    let zn = sim.app.zoom.as_ref().map(|z| (z.scale, z.fit));
                    sim.check(
                        "zoom_native_1to1",
                        zn.is_some_and(|(sc, fit)| !fit && (sc - unit).abs() < 1e-4),
                        &format!("{zn:?} unit={unit:.3}"),
                    );
                    sim.tap(193.0, by); // 适配窗口
                    sim.idle(1);
                    sim.check("zoom_fit_window", sim.app.zoom.as_ref().is_some_and(|z| z.fit), "");
                    // 拖动平移：offset 跟手移动，fit 取消
                    let off0 = sim.app.zoom.as_ref().map(|z| z.offset).unwrap_or((0.0, 0.0));
                    sim.drag_steps(206.0, 430.0, 246.0, 460.0, 5);
                    sim.release(246.0, 460.0);
                    sim.idle(1);
                    let zpan = sim.app.zoom.as_ref().map(|z| (z.offset, z.fit));
                    sim.check(
                        "zoom_drag_pan",
                        zpan.is_some_and(|(o, fit)| !fit && (o.0 - off0.0).abs() > 5.0),
                        &format!("{zpan:?}"),
                    );
                    // 工具栏 1 秒无操作自动收起；鼠标移到屏幕底部应自动唤出；点图片刷新；点「关闭」退出
                    sim.idle(70);
                    sim.check("zoom_toolbar_auto_hide", sim.app.zoom.as_ref().is_some_and(|z| !z.bar_shown), "");
                    sim.move_to(206.0, 892.0 - 20.0);
                    sim.idle(1);
                    sim.check("zoom_toolbar_hover_bottom_shows", sim.app.zoom.as_ref().is_some_and(|z| z.bar_shown), "");
                    sim.tap(206.0, 430.0); // 点图内刷新工具栏（不关闭）
                    sim.idle(1);
                    sim.check("zoom_tap_image_keeps_open", sim.app.zoom.as_ref().is_some_and(|z| z.bar_shown), "");
                    sim.tap(315.0, by); // 关闭
                    sim.idle(1);
                    sim.check("zoom_close_button", sim.app.zoom.is_none(), "");
                } else {
                    sim.check("zoom_toolbar_shown", false, "zoom missing");
                }
            }
            sim.app.close_book();
            sim.idle(2);
        }
        // 我的页：封面后台任务仍未完成时也不应驱动 needs_frame 空转（切换页面不再跑 CPU）
        sim.app.view = crate::app::View::Shelf;
        sim.app.shelf_tab = 1;
        sim.idle(1);
        sim.check("my_tab_no_cover_frames", !sim.app.needs_frame() && !sim.app.covers_poll_pending(), "");
        // toast 静止保持阶段不驱动 60fps 重绘，只在淡入/淡出阶段补帧
        {
            let now = sim.app.time;
            sim.app.toast = Some(("测试".to_string(), now - 0.8));
            sim.check("toast_hold_no_redraw", !sim.app.needs_frame(), "");
            sim.app.toast = Some(("测试".to_string(), now - 0.05));
            sim.check("toast_fade_in_frames", sim.app.needs_frame(), "");
            sim.app.toast = Some(("测试".to_string(), now - 1.7));
            sim.check("toast_fade_out_frames", sim.app.needs_frame(), "");
            // 拖入「已加入 / 已存在」延长 0.5s：2.05s 时普通提示已过期，长提示仍显示
            sim.app.toast_long("已存在");
            sim.app.toast = Some(("已存在".to_string(), now - 2.05));
            sim.check("toast_long_still_visible", sim.app.toast_dur > 2.0 && sim.app.toast.is_some(), "");
            sim.app.toast = None;
            sim.app.toast_dur = 1.9;
        }
        sim.app.shelf_tab = 0;

        // 重开同一本书：页码缓存（pages.txt / 内存 memo）命中时不再重新逐章统计全书页数。
        // 用 target/debug/books 里的书（不要用外部引用路径，否则 open_path 会把它登记到 refs.txt 污染后续回归）。
        {
            let p = sim
                .app
                .lib
                .entries
                .iter()
                .find(|e| e.path.starts_with(crate::settings::data_dir().join("books")))
                .or_else(|| sim.app.lib.entries.first())
                .map(|e| e.path.clone());
            if let Some(p) = p {
                sim.app.open_path(&p);
                sim.idle(2);
                let key = sim.app.cur_key.clone();
                let (sig, total1) = {
                    let r = sim.app.reader.as_mut().unwrap();
                    let sig = r.pages_cache_sig();
                    let mut total = None;
                    for _ in 0..800 {
                        let (_, t) = r.book_page();
                        if t.is_some() {
                            total = t;
                            break;
                        }
                    }
                    (sig, total)
                };
                // 关闭时会 sync_pages_memo：即使统计是在绘制尾段完成、没等到下一次 ui_tick，也要落盘。
                sim.app.close_book();
                let saved = sim.app.pages_memo.get(&key, &sig).is_some();
                sim.app.open_path(&p);
                // 命中缓存时开书当下就应拿到全书总页数（不等下一帧重新统计）
                let immediate = {
                    let r = sim.app.reader.as_mut().unwrap();
                    (!r.pages_pending(), r.book_page().1)
                };
                sim.idle(2);
                let pending2 = sim.app.reader.as_ref().unwrap().pages_pending();
                sim.check(
                    "reopen_book_pages_cache_hit",
                    saved && total1.is_some() && immediate.0 && immediate.1 == total1 && !pending2,
                    &format!("saved={saved} total1={total1:?} immediate={immediate:?} pending2={pending2}"),
                );
                sim.app.close_book();
                // 排版设置/窗口尺寸变过之后，pages.txt 里留着旧签名的条目：
                // 重新开书必须识别为失效并真正重扫一次，扫完立刻用新签名覆盖旧条目，
                // 之后再次打开才能直接命中（不能只靠旧总页数遮挡）。
                if let (Some(total1), true) = (total1, saved) {
                    // 模拟重启后没有内存里的缓存 Reader：只剩 pages.txt 里的旧签名条目。
                    sim.app.cached_reader = None;
                    sim.app.pages_memo.put(&key, "0000000000000000", &[1usize; 16]);
                    sim.app.open_path(&p);
                    let miss = sim.app.reader.as_ref().unwrap().pages_pending();
                    let mut done = false;
                    for _ in 0..120 {
                        sim.idle(1);
                        if !sim.app.reader.as_ref().unwrap().pages_pending() {
                            done = true;
                            break;
                        }
                    }
                    sim.app.close_book();
                    let rewritten = sim
                        .app
                        .pages_memo
                        .get(&key, &sig)
                        .is_some_and(|c| c.iter().sum::<usize>() == total1);
                    sim.app.open_path(&p);
                    let hit = {
                        let r = sim.app.reader.as_mut().unwrap();
                        (!r.pages_pending(), r.book_page().1)
                    };
                    sim.check(
                        "stale_pages_cache_rescanned_and_rewritten",
                        miss && done && rewritten && hit.0 && hit.1 == Some(total1),
                        &format!("miss={miss} done={done} rewritten={rewritten} hit={hit:?} want={total1}"),
                    );
                    sim.app.close_book();
                }
                // 快速「打开→返回→再打开」：返回时保留 Reader，重开不再重开 EPUB/重排首章，
                // 并且上次没扫完的全书页数统计进度也要接着走，不能每次从第 0 章重算。
                {
                    sim.app.open_path(&p);
                    let key = sim.app.cur_key.clone();
                    sim.app.close_book();
                    sim.app.pages_memo.remove(&key);
                    sim.app.open_path(&p);
                    {
                        let r = sim.app.reader.as_mut().unwrap();
                        let sig = (r.w.to_bits(), r.h.to_bits(), r.spacing.to_bits());
                        r.pages_sig = None;
                        r.pages_scan = Some((sig, 1));
                        r.page_counts.clear();
                        r.page_counts.insert(0, 1);
                    }
                    let (pending1, scan1) = {
                        let r = sim.app.reader.as_ref().unwrap();
                        (r.pages_pending(), r.pages_scan.map(|(_, i)| i).unwrap_or(0))
                    };
                    sim.app.close_book();
                    sim.app.open_path(&p);
                    let (pending2, scan2) = {
                        let r = sim.app.reader.as_ref().unwrap();
                        (r.pages_pending(), r.pages_scan.map(|(_, i)| i).unwrap_or(0))
                    };
                    let mut done = !pending2;
                    for _ in 0..160 {
                        if done {
                            break;
                        }
                        sim.idle(1);
                        done = !sim.app.reader.as_ref().unwrap().pages_pending();
                    }
                    let total = sim.app.reader.as_mut().unwrap().book_page().1;
                    sim.app.close_book();
                    sim.app.open_path(&p);
                    let immediate = {
                        let r = sim.app.reader.as_mut().unwrap();
                        (!r.pages_pending(), r.book_page().1)
                    };
                    sim.check(
                        "rapid_reopen_reuses_reader_and_scan_progress",
                        pending1 && pending2 && scan2 >= scan1 && scan1 > 0 && done && total.is_some()
                            && immediate.0 && immediate.1 == total,
                        &format!(
                            "pending1={pending1} scan1={scan1} pending2={pending2} scan2={scan2} done={done} total={total:?} immediate={immediate:?}"
                        ),
                    );
                    sim.app.close_book();
                }
                sim.app.view = crate::app::View::Shelf;
                sim.app.shelf_tab = 0;
            }
        }

        // 窗口位置/尺寸记忆：几何变化要标脏并在退出前落盘（之前 Moved 只改内存，退出不重写 settings.txt）
        {
            sim.app.remember_window_geometry(123, 77, 900, 780);
            sim.check("win_geometry_marks_dirty", sim.app.settings_dirty_at.is_some(), "");
            sim.app.flush_deferred_saves();
            let txt = std::fs::read_to_string(crate::settings::data_dir().join("settings.txt")).unwrap_or_default();
            sim.check(
                "win_geometry_persisted",
                txt.contains("win=123,77,900,780"),
                &txt.lines().find(|l| l.starts_with("win=")).unwrap_or("").to_string(),
            );
        }
    }

    sim.app.notes.clear("__uitest__");
    sim.app.marks.clear("__uitest__");
    sim.app.notes.clear(&real_key);
    sim.app.marks.clear(&real_key);
    restore(&snapshot);
    println!("UITEST DONE pass={} fail={}", sim.pass, sim.fail);
}
