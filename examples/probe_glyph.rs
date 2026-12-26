use std::sync::Arc;

fn main() {
    let path = std::env::args().nth(1).expect("font path");
    let px: f32 = std::env::args()
        .nth(2)
        .and_then(|v| v.parse().ok())
        .unwrap_or(24.0);
    let bytes = std::fs::read(&path).unwrap();
    let mut db = fontdb::Database::new();
    // 走和真机一样的路径：从文件加载（memmap SharedFile）
    db.load_fonts_dir(std::path::Path::new(&path).parent().unwrap());
    // 只保留这一个文件对应的 face，避免被本机其它字体干扰
    let want = std::path::Path::new(&path).file_name().map(|s| s.to_os_string());
    let faces: Vec<_> = db
        .faces()
        .filter(|f| {
            let p = match &f.source {
                fontdb::Source::File(p) => Some(p.as_path()),
                fontdb::Source::SharedFile(p, _) => Some(p.as_path()),
                _ => None,
            };
            p.and_then(|p| p.file_name()).map(|n| Some(n.to_os_string()) == want).unwrap_or(false)
        })
        .map(|f| (f.id, f.index, f.families.clone(), f.weight))
        .collect();
    println!("faces in db={} matched={}", db.faces().count(), faces.len());
    for (i, j, fam, w) in faces.iter().take(10) {
        println!("  id={:?} index={} fam={:?} w={:?}", i, j, fam, w);
    }
    // 单独建一个只含该文件的 db
    let mut db2 = fontdb::Database::new();
    db2.load_font_data(bytes);
    let fonts = sumire::render::glyph::load(Arc::new(db2), px, None, None).expect("fonts");
    for ch in [
        '注', '音', '测', '試', '擡', '頭', '漢', 'あ', 'A', 'a', '✖', '▮', '❚', '■', '🎉', '…',
    ] {
        match fonts.mask_at(px, ch, false, false, 0) {
            Some(m) => {
                let sum: u32 = m.cov.iter().map(|&x| x as u32).sum();
                let mx = m.cov.iter().copied().max().unwrap_or(0);
                println!(
                    "U+{:04X} {ch}: w={} h={} ox={} oy={} cov_sum={} max={}",
                    ch as u32, m.w, m.h, m.ox, m.oy, sum, mx
                );
            }
            None => println!("U+{:04X} {ch}: None", ch as u32),
        }
    }
}