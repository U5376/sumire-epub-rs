//! 书架导入：按路径打开单个 EPUB，并把封面转成书架缩略图。
//!
//! 导入不再遍历目录：手机存储动辄几万个文件，全盘扫描既慢又费电，
//! 桌面端一次导入整个文件夹也常把不想看的书一起塞进书架。
//! 现在只认一个明确的路径（PC 上点「选择文件…」用系统对话框选，或直接粘贴路径），
//! 一次导入一本；封面提取照旧走 `library::import_file` → `ensure_cover`。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};

use crate::library::Library;

/// 封面母版尺寸：2:3，书架格子按这个比例画。
///
/// 书架格子在常见屏幕上只有 160~500 物理像素宽（桌面 900 宽窗口约 160，
/// 手机竖屏约 490），512 已经覆盖绝大多数情况；上屏时再按格子实际像素
/// 缩放（见 `decode_cover`），所以这里不必按原图或 600x900 那种分辨率存。
pub const COVER_W: u32 = 512;
pub const COVER_H: u32 = 768;
/// WebP 质量：512x768 下 80 大约 40~80KB。
const COVER_QUALITY: f32 = 80.0;

fn is_epub(p: &Path) -> bool {
    p.extension()
        .map(|e| e.to_string_lossy().eq_ignore_ascii_case("epub"))
        .unwrap_or(false)
}

/// 后台导入的进度消息。
enum ImportMsg {
    /// 正在处理哪个文件（一次只导入一本，所以只有这一条）。
    Step(String),
    /// 导入结束：(是否成功, 重新扫描后的书库)。
    Done(bool, Library),
}

/// 导入界面状态：一个路径输入框 + 导入按钮（PC 另有系统文件对话框）。
pub struct ImportUi {
    /// 待导入的路径（可以粘贴，也可以由文件对话框填入）。
    pub path: String,
    pub importing: bool,
    /// 正在处理的文件名。
    pub current: String,
    /// 最近一次导入结果的提示（文本, 显示到什么时候）。
    pub note: Option<(String, f64)>,
    /// 路径本身的问题（不存在 / 是目录 / 不是 EPUB）。
    pub error: Option<String>,
    imp_rx: Option<Receiver<ImportMsg>>,
}

impl Default for ImportUi {
    fn default() -> Self {
        Self::new()
    }
}

impl ImportUi {
    pub fn new() -> ImportUi {
        ImportUi {
            path: String::new(),
            importing: false,
            current: String::new(),
            note: None,
            error: None,
            imp_rx: None,
        }
    }

    /// 文件对话框选中的路径填进输入框（是否立刻导入由调用方决定）。
    pub fn set_path(&mut self, p: &Path) {
        self.path = p.to_string_lossy().to_string();
        self.error = None;
    }

    /// 导入输入框里的路径。路径不合法时把原因写进 `error`，不开线程。
    pub fn start(&mut self) {
        if self.importing {
            return;
        }
        // Windows 资源管理器「复制为路径」会带一对双引号，粘贴进来要剥掉。
        let raw = self.path.trim().trim_matches('"').trim().to_string();
        if raw.is_empty() {
            self.error = Some("先填一个 EPUB 文件的路径".to_string());
            return;
        }
        let src = PathBuf::from(&raw);
        let md = match fs::metadata(&src) {
            Ok(m) => m,
            Err(e) => {
                self.error = Some(format!("打不开这个路径：{e}"));
                return;
            }
        };
        if md.is_dir() {
            self.error = Some("这是个文件夹，请填单个 EPUB 文件的路径".to_string());
            return;
        }
        if !is_epub(&src) {
            self.error = Some("不是 EPUB 文件（扩展名必须是 .epub）".to_string());
            return;
        }
        self.path = raw;
        self.error = None;
        self.note = None;
        self.current.clear();
        self.importing = true;

        let (tx, rx) = channel();
        self.imp_rx = Some(rx);
        // 拷贝 + 解压封面 + 重扫书库都在后台做：一本几十 MB 的 EPUB
        // 在 UI 线程里转码封面会把界面冻住一两秒。
        std::thread::spawn(move || {
            let name = src
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let _ = tx.send(ImportMsg::Step(name));
            let ok = crate::library::import_file(&src, None).is_some();
            let lib = Library::scan();
            let _ = tx.send(ImportMsg::Done(ok, lib));
        });
    }

    /// 推进后台任务；有新书库时返回它（调用方负责替换 `App::lib`）。
    pub fn poll(&mut self, now: f64) -> Option<Library> {
        let mut lib = None;
        let mut msgs: Vec<ImportMsg> = Vec::new();
        if let Some(rx) = self.imp_rx.as_ref() {
            while let Ok(m) = rx.try_recv() {
                msgs.push(m);
            }
        }
        for m in msgs {
            match m {
                ImportMsg::Step(name) => self.current = name,
                ImportMsg::Done(ok, l) => {
                    self.importing = false;
                    let name = std::mem::take(&mut self.current);
                    self.imp_rx = None;
                    self.note = Some((
                        if ok {
                            format!("已加入书架：{name}")
                        } else {
                            "导入失败：文件读不出来或不是 EPUB".to_string()
                        },
                        now + 4.0,
                    ));
                    lib = Some(l);
                }
            }
        }
        lib
    }
}

/// 把任意图片转成书架用的封面母版（512x768 WebP，居中裁切保持 2:3）。
pub fn encode_cover(bytes: &[u8]) -> Option<Vec<u8>> {
    // WebP 源直接按目标尺寸解码（libwebp 在 YUV→RGB 那步顺带缩放），
    // 省掉整张原图解码 + 大图重采样这两笔开销。
    if let Some((w, h)) = crate::render::webp_size(bytes) {
        if w > 0 && h > 0 {
            let (tw, th) = cover_fit(w, h);
            if let Some((data, dw, dh)) = crate::render::webp_decode_scaled(bytes, tw, th) {
                return finish_cover(data, dw, dh);
            }
        }
    }
    let (data, w, h) = crate::render::decode_rgba(bytes)?;
    finish_cover(data, w, h)
}

/// 按 2:3 解码封面到显示尺寸，供书架格子当纹理用。
///
/// 书架格子常见的物理像素宽度只有一两百到五百，直接上传 512x768 的母版
/// 每本书要占 1.5MB 显存，而且缩小到 160 点时是 3 倍下采样，边缘容易出锯齿。
/// 这里按格子实际像素解码：上屏基本 1:1，既清楚也不浪费。
pub fn decode_cover(bytes: &[u8], w: u32, h: u32) -> Option<(Vec<u8>, u32, u32)> {
    if w == 0 || h == 0 {
        return None;
    }
    // 书库里的封面都是 WebP：让 libwebp 直接按目标尺寸解码，缩放融进 YUV→RGB 那一步。
    if let Some(v) = crate::render::webp_decode_scaled(bytes, w, h) {
        return Some(v);
    }
    // 兜底：书库里还没有 covers 文件、直接读的 EPUB 内嵌图。先按 2:3 裁切再缩，
    // 免得把 3:4 的插画硬拉成 2:3 变形。
    let (data, sw, sh) = crate::render::decode_rgba(bytes)?;
    let img = image::RgbaImage::from_raw(sw, sh, data)?;
    let (cw, ch) = cover_fit(sw, sh);
    let crop = image::imageops::crop_imm(&img, (sw - cw) / 2, (sh - ch) / 2, cw, ch).to_image();
    let scaled = if (cw, ch) == (w, h) {
        crop
    } else {
        image::imageops::resize(&crop, w, h, image::imageops::FilterType::Lanczos3)
    };
    Some((scaled.into_raw(), w, h))
}

/// 解码结果 → 裁成 2:3 → 缩放到母版尺寸 → 编 WebP。
fn finish_cover(data: Vec<u8>, w: u32, h: u32) -> Option<Vec<u8>> {
    if w == 0 || h == 0 {
        return None;
    }
    let img = image::RgbaImage::from_raw(w, h, data)?;
    let (cw, ch) = cover_fit(w, h);
    let x = (w - cw) / 2;
    let y = (h - ch) / 2;
    let crop = image::imageops::crop_imm(&img, x, y, cw, ch).to_image();
    // 目标尺寸已经对齐就不用再重采样：封面多数本来就是 2:3，解码即成品。
    let scaled = if (cw, ch) == (COVER_W, COVER_H) {
        crop
    } else {
        image::imageops::resize(&crop, COVER_W, COVER_H, image::imageops::FilterType::Triangle)
    };
    webp_encode(&scaled)
}

/// 按 2:3 覆盖裁切算出的裁切尺寸（以母版尺寸为目标，最大不超过原图）。
fn cover_fit(w: u32, h: u32) -> (u32, u32) {
    // 宽高比 2:3：图比目标「宽」就按高裁，比目标「高」就按宽裁。
    if w * COVER_H >= h * COVER_W {
        let ch = h.min(COVER_H);
        let cw = ((ch as u64 * COVER_W as u64) / COVER_H as u64).max(1) as u32;
        (cw.min(w), ch)
    } else {
        let cw = w.min(COVER_W);
        let ch = ((cw as u64 * COVER_H as u64) / COVER_W as u64).max(1) as u32;
        (cw, ch.min(h))
    }
}

fn webp_encode(img: &image::RgbaImage) -> Option<Vec<u8>> {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let mut out: *mut u8 = std::ptr::null_mut();
    let n = unsafe {
        libwebp_sys::WebPEncodeRGBA(
            img.as_raw().as_ptr(),
            w as i32,
            h as i32,
            (w * 4) as i32,
            COVER_QUALITY,
            &mut out,
        )
    };
    if n == 0 || out.is_null() {
        return None;
    }
    let v = unsafe { std::slice::from_raw_parts(out, n as usize).to_vec() };
    unsafe { libwebp_sys::WebPFree(out.cast()) };
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::{decode_cover, webp_encode};

    fn solid(w: u32, h: u32) -> image::RgbaImage {
        image::RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
        })
    }

    #[test]
    fn decode_cover_matches_requested_pixels() {
        // 书架格子的纹理必须正好是格子像素数：小于它上屏会糊，大于它就是白占显存。
        let bytes = webp_encode(&solid(512, 768)).expect("encode");
        for (w, h) in [(192u32, 288u32), (512, 768), (640, 960)] {
            let (data, dw, dh) = decode_cover(&bytes, w, h).expect("decode");
            assert_eq!((dw, dh), (w, h));
            assert_eq!(data.len(), (w * h * 4) as usize);
        }
    }
}