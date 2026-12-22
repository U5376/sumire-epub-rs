# sumire-epub-rs — Rust 端 EPUB 阅读器 规格书

> 本文是**施工图纸**，不是实测报告。下一个对话按此文档直接开工，不要重新论证选型。
> 文中所有"参考实现"路径均为本机真实代码，可直接读取对照。

## 0. 交接信息

### 0.1 参考实现（已验证可用，是行为规格的真值源）

| 路径 | 内容 | 用途 |
|---|---|---|
| `C:\GitHub\sesame-to-ruby\reader_view.py` | 纯 Python 排版引擎（**不依赖 Tk**），约 2200 行 | **1:1 移植源**：文本变换、ruby、行盒、分页、命中测试 |
| `C:\GitHub\sesame-to-ruby\class_list.py` | `CanvasReader`（约 1515 行）、`FlatScrollbar`、`ReaderTheme`、设置项、边缘热区 | **行为规格源**：视口/翻页/滚动/选区/滚动条/热区 |
| `C:\GitHub\ireader` | iReader74 的 ARM64 逆向工程（机器码补丁台账） | **只抄规格**：交互参数终值、验收清单、几何 bounds、验证方法论 |
| `C:\GitHub\image-converter-rust\纯webp版` | Rust CLI 工具，已用 UPX 发布 | **Cargo 省体积配置** + 本机 UPX 压缩比基准 |
| `C:\GitHub\ireader\test_all.epub` | 825 KB 测试样本，含 ruby | 跨端回归样本 |

### 0.2 已确认的本机工具链

- `cargo 1.100.0` / `rustc 1.100.0`
- `upx` 位于 `C:\Rust\.cargo\upx.exe`
- 实测 UPX `--best` 压缩比 **32.53%**（2,436,608 B → 792,576 B），体积估算以这个数为准

### 0.3 命名

- 目录 / crate / 二进制名：`sumire-epub-rs`（crate 名 `sumire-epub-rs`，bin 名 `sumire`）
- crates.io 与 GitHub 均无同名冲突（已查：`sumire-epub` / `sumire-reader` / `sumire-epub-rs` 全部空闲）
- 备选（若要改）：`sumire-epub`（更短）、`sumirebunko`（菫文庫，日式味）、`sumirepress`（菫出版）

---

## 1. 目标与非目标

### 1.1 目标

1. **Windows 单 exe**，`UPX --best` 后 **≤ 2.5 MB**（硬上限 3 MB）。
2. **安卓可编译**：同一套核心代码（解析/排版/渲染），只替换窗口与呈现层。
3. **手感 1:1 复刻现有阅读窗**：ruby 注音、傍点（kenten）、三种阅读模式、模式无缝切换、边缘热区翻页、选区 ↔ 源码偏移双向同步、隐藏式自绘滚动条。
4. **新增完整阅读器功能**：书架、侧边栏目录、顶栏、底栏、书籍信息（OPF metadata）、设置面板。

### 1.2 非目标（v1 明确不做，但要留接口）

- 竖排（`writing-mode: vertical-rl`）
- 全文搜索的倒排索引（先做线性扫描 + 高亮）
- DRM / MOBI / AZW3 / PDF
- 跨端**页码**同步（只同步百分比，原因见 §12.3）
- 双指缩放、书签批注导出

---

## 2. 技术选型（已定，不要再论证）

### 2.1 决策表

| 层 | 选型 | 理由 |
|---|---|---|
| 窗口/事件 | `winit` | Windows 原生、Android 有 `android-activity` 后端 |
| UI 外壳 | `egui` + `egui-winit` + `egui_glow` + `glow` | 书架/目录/设置面板零成本；**egui 仓库自带 `examples/android`，是官方承认的安卓路径** |
| 阅读区渲染 | `tiny-skia`（纯 CPU 光栅） | 跨端一致、无 GPU 依赖、像素级可控 |
| 字形 | `ab_glyph` + `fontdb` | 只做"逐字符 advance + outline"，不做复杂 shaping |
| EPUB 容器 | `zip`（`deflate` 特性，走 miniz_oxide） | 纯 Rust |
| XML | `quick-xml`（`default-features = false`） | OPF/NCX/nav 解析 |
| HTML | **自写轻量标签扫描**（照抄 `_transform` 的规则） | 不需要 DOM 树 |
| 图片 | `image`（`default-features = false, features = ["png","jpeg","webp"]`） | 纯 Rust webp，不引入 libwebp C 绑定（否则破坏 Android 交叉编译的干净度） |

### 2.2 禁用清单（违反则体积/安卓必崩）

| 禁用 | 原因 |
|---|---|
| `eframe` | **官方不支持 Android** |
| `softbuffer` | 无 Android 后端（只有 Win32/X11/Wayland/Cocoa/KGX/Redox） |
| `wgpu` | 未压缩 +20~30 MB，2D 用不上 |
| `cosmic-text` / `rustybuzz` / `swash` | +2.5 MB 未压缩；本项目排版本就不走完整 shaping |
| `html5ever` | +1.2~1.8 MB；现有 `_transform` 是标签扫描，不需要 DOM |
| `webp` crate（libwebp 绑定） | C 依赖，破坏交叉编译；`image` 自带纯 Rust 解码 |
| 打包 CJK 字体 | Noto Sans CJK 单字重 16~20 MB，体积直接翻倍 |
| `clap` / `rayon` / `walkdir` | CLI 工具链依赖，阅读器不需要（rayon 可等性能实测后再加） |
| `serde` / `serde_json` | 配置与进度用手写 `key=value` 文本（§10），省一条依赖链 |

### 2.3 Cargo 骨架

```toml
[package]
name = "sumire-epub-rs"
version = "0.1.0"
edition = "2021"

[[bin]]
name = "sumire"
path = "src/main.rs"

[dependencies]
winit = "0.30"
egui = { version = "0.3x", default-features = false }   # 三个 egui crate 必须同版本号
egui-winit = { version = "0.3x", default-features = false }
egui_glow = { version = "0.3x", default-features = false }
glow = "0.13"
tiny-skia = { version = "0.11", default-features = false, features = ["std"] }
ab_glyph = "0.2"
fontdb = { version = "0.16", default-features = false, features = ["fs", "memmap"] }
zip = { version = "2", default-features = false, features = ["deflate"] }
quick-xml = { version = "0.36", default-features = false }
image = { version = "0.25", default-features = false, features = ["png", "jpeg", "webp"] }

[profile.release]
opt-level = "z"
lto = true
codegen-units = 1
panic = "abort"
strip = true
```

要点：`egui` 必须 `default-features = false`（否则会打包 Ubuntu-Light + NotoEmoji + emoji-icon-font，未压缩约 1 MB）；字体全部走 `fontdb` 加载系统字体。

---

## 3. 体积预算

### 3.1 估算（未压缩，基于 §2 选型）

| 组成 | 估算 |
|---|---|
| egui + epaint（无内置字体） | ~0.8 MB |
| egui-winit + winit | ~0.5 MB |
| glutin + glow + gl | ~0.6 MB |
| tiny-skia | ~1.1 MB |
| ab_glyph + fontdb（两边共用） | ~0.5 MB |
| image（png/jpeg/webp） | ~1.2 MB |
| zip + flate2 + quick-xml | ~0.7 MB |
| 业务代码（解析/排版/渲染/书架/目录/顶底栏） | ~1.2~1.5 MB |
| **合计** | **≈ 6.6~7.0 MB** |

→ `UPX --best` 按实测 32.53% ≈ **2.1~2.3 MB**。

### 3.2 验收阈值

| 阶段 | 上限 |
|---|---|
| M0（骨架跑通） | 未压缩 ≤ 7.5 MB |
| M2（阅读区可显示） | UPX 后 ≤ 2.6 MB |
| 发布 | UPX 后 ≤ 2.5 MB |

出包策略：同时产出 `sumire.exe`（UPX）与 `sumire_clean.exe`（不压缩），防杀软误报（UPX 壳是 Defender/360 高危特征）。

---

## 4. 目录结构

```
C:\GitHub\sumire-epub-rs\
├─ Cargo.toml
├─ SPEC.md                     (本文)
├─ measure.ps1                 build --release → 报体积 → upx --best → 报体积
├─ assets\icon.png             窗口图标（≤ 32×32，纯 Rust 解码）
└─ src\
   ├─ main.rs                  入口分发：desktop / android
   ├─ app.rs                   顶层状态机（书架 ⇄ 阅读），持有 egui Context
   ├─ platform\
   │  ├─ mod.rs                trait Presenter + 事件循环抽象
   │  ├─ desktop.rs            winit + glutin + egui_glow（Windows/Linux/macOS）
   │  └─ android.rs            #[cfg(target_os="android")] android_main 胶水
   ├─ epub\
   │  ├─ mod.rs                Book：打开/元数据/章节清单/资源读取
   │  ├─ opf.rs                OPF 解析（metadata / manifest / spine）
   │  ├─ toc.rs                NCX + nav.xhtml 解析成目录树
   │  └─ container.rs          zip 封装 + mimetype 校验 + 资源 LRU
   ├─ text\
   │  ├─ mod.rs                build_reader_view 移植（管线总调度）
   │  ├─ tags.rs               _transform：轻量标签扫描 + 实体解码
   │  ├─ ruby.rs               ruby / kenten → 注音与傍点区间
   │  ├─ styles.rs             h1-h6 / bold / italic / underline / strike 区间
   │  └─ rules.rs              <hr>、图片占位、空行归一化、首行缩进
   ├─ layout\
   │  ├─ mod.rs                LayoutEngine：断行、禁则、原子盒
   │  ├─ metrics.rs            StyleMetrics + 宽度缓存（跨章复用）
   │  └─ page.rs               _paginate / page_tops / page_of_y
   ├─ render\
   │  ├─ mod.rs                页面合成（tiny-skia Pixmap）
   │  ├─ glyph.rs              ab_glyph 字形缓存 + Path 复用
   │  └─ theme.rs              深浅主题配色表
   ├─ reader\
   │  ├─ mod.rs                ReaderView：视口、三模式、翻页、滚动
   │  ├─ selection.rs          三级映射（屏幕 ↔ 显示偏移 ↔ 源码偏移）
   │  └─ scrollbar.rs          自绘隐藏式滚动条
   ├─ ui\
   │  ├─ mod.rs                egui 界面总装
   │  ├─ shelf.rs              书架
   │  ├─ toc.rs                侧边栏目录
   │  ├─ bars.rs               顶栏 / 底栏
   │  └─ settings.rs           设置面板 + 主题 + 字体选择
   └─ store.rs                 settings / 进度 / 书库索引（手写文本）
```

---

## 5. 数据模型（1:1 移植 `reader_view.py`）

### 5.1 解析结果

```rust
pub struct ReaderView {
    pub text: String,                 // 显示文本（已剥离全部标签）
    pub src_map: Vec<u32>,            // 显示偏移 -> 源码字节偏移（与 text 等长，按字符索引）
    pub rubies: Vec<RubyUnit>,        // { start(显示偏移), base, rt, src, src_end }
    pub headings: Vec<(u32, u32, u8)>,// (start, end, level 1..=6)
    pub images: Vec<(u32, String)>,   // (显示偏移, 资源 src)
    pub rules: Vec<u32>,              // <hr> 的显示偏移
    pub img_inline: Vec<u32>,         // 行内图（同行还有文字）的显示偏移
    pub styles: Vec<(u32, u32, Style)>, // bold / italic / bold_italic / h1..h6（不重叠）
    pub deco: Vec<(u32, u32, Deco)>,  // underline / strike
    pub emph: Vec<(u32, u32)>,        // 傍点区间
}
```

关键不变式（移植时必须保持，选区/反查全靠它）：

1. `src_map.len() == text.chars().count()`，索引单位是**字符**不是字节。
2. `src_map` 单调不减。
3. `styles` / `deco` / `emph` 区间互不重叠（`_merge_font_ranges` 已合并）。
4. `rubies.start` 指向 base 首字符的显示偏移；`src`/`src_end` 是源码字节区间，用于选区扩展。

### 5.2 行盒

```rust
pub struct InlineBox {          // 插在文本流里的原子盒：注音或图片
    pub kind: BoxKind,          // Ruby | Image
    pub offset: u32,
    pub span: u32,
    pub width: f32,
    pub base_text: String, pub base_width: f32,
    pub rt_text: String, pub rt_width: f32, pub rt_height: f32,
    pub height: f32,
}

pub struct Cell {               // 行内一个绘制单元（同样式的一段文本，或一个原子盒）
    pub kind: CellKind,         // Text | Box
    pub x: f32, pub width: f32,
    pub start: u32, pub end: u32,
    pub style: Style,
    pub text: String,
    pub r#box: Option<InlineBox>,
    pub top: f32, pub bottom: f32, pub rt_baseline: f32,
}

pub struct Line {
    pub index: u32,
    pub y_top: f32, pub baseline: f32, pub height: f32,
    pub cells: Vec<Cell>,
    pub start: u32, pub end: u32,
    pub emph_y: f32,   // 傍点圆心 y；< 0 表示本行无傍点
    pub emph_r: f32,   // 傍点半径（与排版预留带宽同源，渲染端不另算）
}
```

### 5.3 排版引擎

`LayoutEngine::layout(text, boxes, style_ranges, width, default_style, rt_style, ruby_gap, pad_x, pad_y, line_spacing, emph_ranges) -> Vec<Line>`

必须复刻的行为（来自 `reader_view.py`）：

| 行为 | 规格 |
|---|---|
| 全角宽度 | 命中 `_WIDE_RANGES`（`0x1100-0x115F`、`0x2E80-0x303E`、`0x3041-0x33FF`、`0x3400-0x4DBF`、`0x4E00-0x9FFF`、`0xA000-0xA4CF`、`0xAC00-0xD7A3`、`0xF900-0xFAFF`、`0xFE30-0xFE4F`、`0xFF00-0xFF60`、`0xFFE0-0xFFE6`、`0x20000-0x3FFFD`）→ 宽度恒 `1em`，**一次量宽后整批填缓存** |
| 零宽字符 | 控制符 / 变体选择符 / ZWSP 等 → 宽度 0，**不进入字形光栅** |
| 西文词块 | ASCII 字母数字 + `' - _` 连成词，整词量宽，不逐字断行；词尾 ASCII 标点（`,` `!` 等）并入词块（否则退回 CJK 字体，词距被撑开） |
| 行首禁则 | `_NO_START`：`、。，．,.!?！？：；:;)]}）〕】》」』〉”’々〻…―ー～%‰℃` 不出现在行首 |
| 行尾禁则 | `_NO_END`：`([{（〔【《「『〈“‘` 不留在行尾 |
| 原子盒 | 注音 / 图片整体不可被行尾劈开 |
| 注音带 | 行顶额外预留 `rt_height + ruby_gap`，与傍点带同高；`rt_baseline` 排版时算好 |
| 傍点带 | 有傍点的行在行顶多留一条带宽，圆心/半径随行高算好写进 `Line` |
| 段首缩进 | `_indent_lines`：全角空格 2 个；`<br>` 续行不缩进；软换行不缩进 |
| 空行 | 块级元素之间空一行（`_PARA_MARK` 折叠，连续块级只留一行） |
| 行高 | `linespace * line_spacing`，`line_spacing` 钳到 `[0.8, 3.0]` |
| 宽度缓存 | 挂在 `StyleMetrics` 上（**跨章/跨窗口复用**），键 = (style, 单字或词串) |

### 5.4 Layout 查询接口（渲染与交互都依赖）

| 方法 | 语义 |
|---|---|
| `line_index_at_y(y)` | 按 y 二分定位行（越界钳到首/末行） |
| `line_of_offset(off)` | 按显示偏移二分定位行 |
| `visible_range(top, bottom)` | 覆盖可见范围的行区间（上下各留 1 行余量） |
| `offset_at(x, y)` | 屏幕坐标 → 显示偏移 |
| `cell_at(x, y)` | 命中的 cell |
| `rects_for_range(start, end)` | 显示偏移区间 → 选区矩形（同行相邻矩形合并，容差 0.6px） |
| `offset_y(off)` | 显示偏移所在行的 `y_top` |
| `page_tops(h, pad)` / `page_of_y(y, h, pad)` / `page_line_ranges(h, pad)` | 见 §8.2 |

### 5.5 双向偏移映射（选区同步核心）

```rust
pub fn disp_to_src_span(src_map: &[u32], span: (u32,u32), rubies: &[RubyUnit]) -> Option<(u32,u32)>;
pub fn src_to_disp_span(src_map: &[u32], span: (u32,u32), rubies: &[RubyUnit]) -> Option<(u32,u32)>;
```

规则：命中注音时把区间扩展到整段 ruby 源码（否则注音区选不中）；`src_to_disp_span` 用 `bisect_left` 双端定位，末尾字符上限取 `len`。

---

## 6. EPUB 解析管线（`text/` 模块）

### 6.1 章节处理顺序（**严格按此顺序，顺序错了 ruby 会错位**）

| 步骤 | 函数 | 输出 |
|---|---|---|
| 1 | `_transform` | 剥离标签，保留 `<body>` 内文本；块级元素 → `_PARA_MARK`，`<br>` → `_BR_MARK`，`<hr>` → `_HR_MARK`，`<img>` → `_IMG_MARK`；实体解码 |
| 2 | `_normalize_breaks` | 源码排版空白折叠，软换行归一化为 `_SOFT_BREAK` |
| 3 | `_indent_lines` | 段首缩进 2 全角空格，记录进 `src_map` |
| 4 | `_extract_rubies` | `<ruby>base<rt>rt</rt></ruby>` → `RubyUnit` + `InlineBox` |
| 5 | `_extract_headings` | `_H_CHARS` 标记 → `headings` |
| 6 | `_extract_inline_styles` | bold/italic/underline/strike/emph 控制字符配对 → `styles` / `deco` / `emph` |
| 7 | `_kenten_to_emph` | 兼容模式（`rt` 只有一个点）→ 普通文字 + 傍点区间 |
| 8 | `_merge_font_ranges` | 标题区间并入 `styles`，合并成不重叠区间 |
| 9 | `_extract_images` | `_IMG_MARK` → `images` + `img_inline` |
| 10 | `_extract_rules` | `_HR_MARK` → `rules` |

实现要点：Python 版用控制字符（`\x01`~`\x1f`）做区间标记，Rust 侧**同样可用**（这些码位在显示文本里一定会被剥离），不必改成 AST。

### 6.2 OPF / 目录

- `container.xml` → OPF 路径 → `metadata`（title / creator / language / identifier / cover）
- `manifest` 按 `media-type` 分流：`application/xhtml+xml` = 章节，图片 = 资源
- `spine` 的 `linear` 决定阅读顺序；`toc` 属性指向 NCX，EPUB3 优先读 `nav.xhtml`
- 目录树：NCX `navMap` 递归 `navPoint`，或 nav 的 `<ol><li><a>`；章节索引与 spine 下标对应

### 6.3 资源缓存

- zip 中央目录只在打开时读一次，之后按名随机读（`ZipArchive` 不重复解析）
- 图片 LRU（上限 64 项 / 32 MB），解码后存 `Pixmap`
- 封面：`metadata` 的 cover 或 `properties="cover-image"`；缩略图缓存到 `cache/<book_id>/cover.png`（长边 300px）

---

## 7. 渲染管线（`render/`）

### 7.1 合成顺序（每帧/每页）

1. 背景色填充（主题 bg，不透明）
2. 选区高亮（`rects_for_range`，半透明叠加）
3. 图片（先画，避免压字）
4. 分隔线（`rules`）
5. 正文文字（逐 `Line` 逐 `Cell`；`Cell::Text` 按字符 advance 摆位）
6. 注音（`rt_text` 用 `rt_baseline`，`rt_style` 度量）
7. 傍点（`emph_y` / `emph_r` 画实心圆）
8. 下划线 / 删除线（`deco` 区间，线宽 = 行高的 1/16，下限 1px）
9. 页码 / 边缘箭头（可选，UI 层画）

### 7.2 字形缓存

```rust
struct GlyphCache {
    faces: HashMap<(FontId, u32 /*px*/, Weight), FontRef>,
    glyphs: HashMap<(FontKey, char), CachedGlyph>,  // GlyphId + Path + bounds
}
```

- 光栅用 `ab_glyph` 的 `outline()` 拿 outline，转 `tiny_skia::Path`，由 tiny-skia 做 AA
- 缓存上限 4096 字形（约 6~10 MB），LRU 淘汰
- 不做 subpixel（灰度 AA 足够，且与 Tk/GDI 观感最接近）

### 7.3 与 egui 的合成

```
tiny_skia::Pixmap (视口尺寸, 不透明)
  → egui::ColorImage (from rgba bytes, 注意 premultiplied alpha)
  → ctx.load_texture(...) / TextureHandle::set(...)
  → ui.painter().image(tex_id, rect, uv, tint)
```

- 翻页模式：整页纹理替换一次
- 滚动模式：**保留"页级位图缓存"**，滚动只重绘新露出的行（blit 已画好的行）
- 性能目标：滚动帧 < 16 ms，翻页 < 30 ms，首章排版 < 300 ms（2 万字章节）

---

## 8. 阅读视图行为规格（`reader/`）—— 本文最关键的一节

### 8.1 几何常量

| 常量 | 值 | 来源/理由 |
|---|---|---|
| `PAGE_BAND` | **24.0 px** | 页眉页脚文字带占位高度：章节名 13px 贴页顶 2px、页码与时间电量 11px 贴页底 6px，墨迹各占约 15 / 17px，再留 7px 呼吸间距 |
| `PAD_Y` | **30.0 px**（默认档 = 标准） | 上下页边距。文本到页边的距离是排版属性，取固定逻辑像素、不随窗口缩放；生效值下限恒为 `PAGE_BAND`（24px），正文与插图不会压到页眉页脚 |
| `PAD_X` | **26.0 px**（默认档 = 标准） | 左右页边距，固定逻辑像素。iReader 的 `Padding + Margin` 是按设备屏宽归一化的（phone35 0.18、pad70 0.27、pad100 0.32），照搬到桌面窗口会越宽越窄，故改用固定值；远大于 `SCROLLBAR_W`，滚动条落在右缘留白里、不压字 |
| `HEAD_PAD` | **18.0 px** | 页眉页脚文字带的左右贴边距离，固定值不跟正文边距联动，调排版边距时章节名/页码位置不动 |
| `SCROLLBAR_W` | **15.0 px** | `FlatScrollbar::WIDTH` |
| 边缘热区 | `clamp(视口宽 * 0.10, 40, 72)` px | 窄条只贴边，正文区不参与翻页（`page_hot_zone`） |
| 短按阈值 | **< 0.35 s 且位移 ≤ 4 px** | 超过即判长按/拖拽 → 归选区，不翻页 |
| 滚动条悬停才显 | 滑块颜色 `#C8C8C8`（浅）/ `#4A4A4A`（深），拖动 `#9E9E9E` / `#6E6E6E` | 无轨道，平时整条隐形 |

### 8.2 分页算法（`_paginate`，必须逐字复刻）

```
pad = clamp(pad_y, 0, height / 4)
limit_h = max(1, height - 2 * pad)
i = 0
while i < n:
    base = lines[i].y_top
    limit = base + limit_h
    j = i + 1
    while j < n && lines[j].y_top + lines[j].height <= limit: j += 1
    ranges.push((i, j))
    i = j
cache_key = (height, pad)
page_tops = [max(0, lines[r.0].y_top - pad) for r in ranges]
page_of_y(y) = 行 y 归属的页（按行下标 bisect，与 page_tops 同口径）
```

要点：**只放整行**；每页页首页底各留 `pad`；单行高于一页时独占一页（不死循环）；结果按 `(height, pad)` 缓存。

### 8.3 三种模式

| 模式 | 值 | 行为 |
|---|---|---|
| 滚动文本 | `Off` | 连续滚动，滚动条可用，页码显示百分比 |
| 章内翻页 | `Chapter` | 整页吸附，翻页范围 = 本章；滚动条停用（只占位） |
| 全局翻页 | `Global` | 整页吸附，翻页范围 = 全书（跨章自动加载下一章） |

### 8.4 无缝切换（前几轮反复修好的成果，**必须完整保留**）

四条硬约束，缺一条就会重新出现"顶部间隔对不上 / 反复切换一直上滚"：

1. **滚动条不参与布局**：用"覆盖式"定位贴在画布右缘留白里（`relx=1.0, x=-15`），**不做 `pack`** 占列。
2. **`PAD_X` 恒等于 `SCROLLBAR_W`**：两种模式画布宽度完全相同 → 切换**不触发任何重排**（`apply_layout` / `relayout_progressive` 一律不许调用）。
3. **翻页模式只"停用"滚动条，不摘除**：`enabled = false` 时清空绘制、`enter/press/move` 全部短路，但**仍然占位**。
4. **切换只做对齐**：
   - 进页模式：读当前视口顶 `y` → `page_of_y(y)` → `goto_page(p)`（页顶 = `page_tops[p]`）
   - 出页模式：`scroll_to_offset(页首行.start, bias=0.0, top_pad = PAD_Y)`
   - 滚动模式恢复位置时**也必须让出 `PAD_Y`**（`top_pad` 参数），否则与页首留白差 14px

行索引定位容差：读视口偏移时用 `PAD_Y + 1px` 作容差，保证两模式取到同一行（`top_offset`）。

验收：在长文本中段反复切换 ≥ 10 轮，视口 `y` 坐标全程不变（参考实现实测稳定在 6127.0 / 5570.0，零漂移）。

### 8.5 边缘热区（点击翻页 vs 选字冲突的解法）

```
press  → 命中热区：只记录 (时刻, 方向, x, y)，不翻页；照常 on_press 落锚点（可长按/拖选）
motion → 位移 > 4px：撤销翻页待定，本次完全归选区
release→ 位移 ≤ 4px 且 (now - t0) < 0.35s：翻页 + cancel_press() 清锚点
         否则：按普通选区收尾
```

即"点击 = 翻页，长按/拖拽 = 选字"。热区命中时**不要**先同步源码区（避免未确认就闪一下）。

### 8.6 滚动条（自绘）

- 宽 15，无轨道，底色 = 阅读区底色（深浅主题都不留异色条）
- 滑块只在鼠标进入滚动条区域时绘制；离开即隐藏
- `set(first, last)` 由视口滚动比例驱动；拖拽阈值同系统手感
- 滚动条**上方区域**也要能滚正文（右缘 15px 不是滚轮死区）
- 位置随工具条高度动态贴合（`y = 工具条高`）

### 8.7 选区与同步

- 三级映射：屏幕坐标 ↔ 显示偏移（`Layout::offset_at`）↔ 源码偏移（`src_map` + `rubies` 扩展）
- 选区矩形合并：同行相邻、`|Δy| < 0.6` 且 `|Δh| < 0.6` 且水平相接 → 合并
- 空行选区画 3px 宽游标块（保证起点可见）
- 双击选词、三击选段（v1 可后置）

### 8.8 页码

- 章内模式：`本章第 n / N 页`
- 全局模式：`全书第 n / N 页`（N 由各章页数累加，章节页数按当前字号/窗口尺寸实时算）
- 滚动模式：百分比（`top_offset / total_height`）
- 切换章节/模式时页码立刻刷新（`notify_page`）

### 8.9 图片

- 块级图：宽 = `min(内容宽, 原图宽) * scale`，高 = `img_ratio * 页高`（`img_ratio` 0.3~1.0，步 0.1，默认 0.8）
- 行内图：作为原子盒插入行内
- 解码失败 → 画占位框 + 文件名

### 8.10 主题配色（照抄现有值）

| 项 | 浅色 | 深色 |
|---|---|---|
| 阅读区 bg / fg | `#FFFFFF` / `#222222` | `#1E1E1E` / `#D4D4D4` |
| 注音 rt | `#666666` | `#8C8C8C` |
| 工具条 bg / fg / accent | `#F0F0F0` / `#555555` / `#0078D4` | `#323233` / `#D4D4D4` / `#0E7AD4` |
| 弹层 bg / hover / track / thumb | `#FFFFFF` / `#E8F1FB` / `#E4E4E4` / `#0078D4` | `#252526` / `#1F3A57` / `#3A3A3A` / `#4FA8E8` |

字体栈：用户选定 CJK 字体 → 系统回退链（Windows: 宋体/微软雅黑/游明朝/メイリオ；Android: Noto Sans CJK）。**西文单独字体族**（衬线 CJK → Cambria/Georgia/Times，无衬线 CJK → Segoe UI/Arial），因为中文衬线体的拉丁字形是等宽 8px、比例全丢。

字号 8~24（默认 12），行距 1.0~3.0（默认 1.4，即「标准」预设），图高 0.3~1.0 步 0.1（默认 0.8）。
三档排版预设（紧凑 / 标准 / 宽松）的行距 / 缩进 / 段距取自 iReader 排版资源
（`LineSpace` / `SectSpace` / `IndentChar`），边距不照搬其 `Padding` + `Margin` 的比例值
（见 8.1，改用固定逻辑像素，只保留「紧凑 < 标准 < 宽松」的相对关系）：左右 18 / 26 / 34 px，
上下从 `PAGE_BAND` 起算 24 / 30 / 38 px，三档都留出与页眉页脚文字带的呼吸间距，见
`settings::TYPO_PRESETS`。字号不随预设变化，与 iReader 一致（其样式资源里没有字号项，
字号是独立滑条）。
插图尺寸上限（`boxes_for` 的 `spec_w` / `spec_h`）就是正文栏可用范围：宽 = `视口宽 - 2*PAD_X`、
高 = `视口高 - 2*生效PAD_Y - 半行额外行距`（图片行行顶会先吃掉半个行距，不预留图底会越过正文栏），
两者都向下对齐到 32px 网格且不做最小值抬升，长条插图不会越出正文栏压到页脚。

---

## 9. UI 外壳（egui）

### 9.1 布局

```
┌──────────────────────────────────────────┐
│ 顶栏 36px：返回 / 书名 / 章节 / 搜索 / 菜单 │
├──────────┬───────────────────────────────┤
│ 侧栏 240px│ 阅读区（tiny-skia 纹理）        │
│ 目录树    │                               │
├──────────┴───────────────────────────────┤
│ 底栏 32px：页码 / 进度条 / 百分比 / 时钟    │
└──────────────────────────────────────────┘
```

顶栏 36px、底栏 32px 取自 `C:\GitHub\ireader\ui.xml` 的 bounds（`bookShelf_head_top_view = [0,0][720,36]`、`tabcontent = [0,36][720,1196]`）。

### 9.2 书架

- 网格：按窗口宽自适应 3~6 列；封面 2:3，圆角 4
- 单元内容：封面缩略 + 书名（最多 2 行省略）+ 作者 + 进度条 + 百分比
- 分区：最近阅读 / 全部 / 文件夹（分类）+ 标签页切换
- 排序：最近阅读 / 书名 / 添加时间 / 手动
- 交互（抄 ireader 参数）：**长按拖动排序，抬升门 `h * 1.5` + 400 ms 触发**；抬升目标改为 content 根层；方向门控（横向位移 > 纵向才判横向移动）；放下瞬时收浮窗；放下后合并加速动画
- 导入：文件对话框（Windows）/ 分享 Intent（Android），拖入 exe 窗口也支持

### 9.3 侧边栏目录

- 树形（`CollapsingHeader`），默认展开当前章路径
- 折叠状态持久化（`expanded_ids`）
- 当前章高亮（accent 色）
- 宽度可拖 200~400 px，双击标题栏收起
- 支持 ireader 的"目录折叠 + 持久化"验收项（A 系列）

### 9.4 顶栏 / 底栏

- 顶栏：返回书架、书名（超长省略）、当前章名、搜索按钮、菜单（主题/排版/关于）
- 底栏：页码 `n/N`、进度条（可点击跳转）、百分比、时钟、电量（Android）
- 沉浸模式：向下滚动隐藏双栏，点击/上滑呼出（参数沿用 ireader `topbar_sim` 的滚动门控）

### 9.5 设置面板

阅读页中央呼出的底部面板，按 iReader 7.4 的样式分三页（左右拖动切页，底部「图标 + 文字」页标签既能点也能当指示器）：

| 页 | 内容 | 行 |
|---|---|---|
| 0 亮度主题 | 亮度（最左按钮切「系统亮度 / 滑条亮度」，右侧滑条）、日间/夜间分段控件 + 正方形主题色卡（含自定义卡）、显示信息占位 | 3 |
| 1 字号排版 | 字号滑条 + 字体下拉框（同一行）、排版预设（紧凑/标准/宽松/自定义）、已保存的自定义方案名 | 3 |
| 2 翻页操作 | 翻页动画（滑动/仿真/无动作分段控件）、翻页热区、上滑返回书架开关、界面大小步进 | 4 |

排版细项（行距 / 段距 / 首行缩进 / 上下边距 / 左右边距）全部收进「自定义排版」弹窗，面板上只留一个入口按钮：原来第二页六行滑条挤在一起，翻页起手经常蹭到，误触调乱排版。弹窗内可把当前五项参数存为命名方案，最多 3 套，落盘到 `settings.txt` 的 `tslot0..2`；方案名按名字列出在第二页底部，点一下即套用，参数与某套方案完全一致时高亮该方案。

面板高度三页一致（行高 44），行数少的页整体垂直居中，切页时控件不会上下跳；最后打开的那一页记在 `panel_page`，下次呼出直接落回原页（拖动落定与标签点击都会记）。选中态统一用蓝色描边（`BarCols::sel`），不跟面板暖橙强调色混用——橙框画在羊皮纸 / 护眼底色上分不清。主题色卡把「浅色」「深色」各自排在本类最前，两套主题表的下标顺序随之变更，旧配置按 v7→v8 映射换算，用户原选主题保持不变。

设置窗口（`ui.rs` 的窗口版）沿用同一份参数与量化步长，分组顺序与面板一致：字号 → 排版预设 → 行距 → 段距 → 首行缩进 → 上下边距 → 左右边距，另有翻页热区、界面缩放、上滑返回等。

### 9.6 输入映射

| 输入 | 行为 |
|---|---|
| 滚轮 | 滚动模式 3 行/次；页模式翻 1 页 |
| 左键点击热区 | 翻页（见 §8.5） |
| 左键拖拽 | 选区（跨行、跨页自动滚动） |
| 右键 | 上下文菜单（复制 / 查词 / 书签） |
| `Ctrl+C` | 复制选区（走源码偏移，注音原文一并复制） |
| `Esc` | 取消选区 / 退出沉浸 |
| 触摸（Android） | 短按 = 翻页；长按 0.35 s = 选字；双指 = v2 |

---

## 10. 持久化（`store.rs`）

不用 serde，手写 `key=value` 文本（省依赖链，格式稳定即可）：

```
data\settings.ini      theme=light / size=12 / spacing=1.0 / img_ratio=0.8
                       font=宋体 / page_mode=off / sidebar_w=240 / pinned=0
data\progress.ini      <book_id>|chapter=3|offset=1234|percent=0.42|updated=1700000000
data\library.ini       <book_id>|path=books\xxx.epub|title=...|added=...|sort=5
cache\<book_id>\cover.png
```

- `book_id` = `hash(绝对路径) + 文件大小 + mtime`，文件被替换即视为新书
- 进度写入节流（≥ 2 s 或翻页/切章时立即写）
- 书库启动时后台线程扫描（不阻塞首帧）

---

## 11. 从 `ireader` 抄什么（**只抄规格，不抄代码**）

### 11.1 可抄（真金）

| 内容 | 具体 |
|---|---|
| 交互参数终值 | 拖拽门 `h × 1.5` + `400 ms`；抬升目标改 content 根层；方向门控；放下瞬时收浮窗；放下合并加速；文件夹选择时顶栏抬升 |
| 几何规格 | `ui.xml` / `ui2.xml` 的 bounds（顶栏 36、内容区 36→1196、网格 cell 尺寸） |
| 验收清单 | `记忆库重建\07_改动数据库` 的 A 系列（目录折叠持久化、书架分类面板、选中态刷新、拖拽残留清零…）→ 直接当 Rust 版 issue 列表 |
| 验证方法论 | `topbar_sim.py`：把 UI 逻辑抽成"可解释执行的状态机 + 场景断言"，全绿才允许打包 → Rust 侧改成 `#[test]` 黄金用例 |
| 测试样本 | `test_all.epub`（含 ruby） |

### 11.2 不能抄

- 所有 patch 地址、`was/now` 字节、so 偏移、smali 寄存器分配（`A25_smali_铁律`）—— ARM64 机器码层面，与 Rust 无关
- iReader 排版器的**未定论假设**（报告里大量"假设 → 实测证伪 → 回滚"，C15/C42 明确标注）。排版规格以 `reader_view.py` 为准

---

## 12. 安卓

### 12.1 路径

- 入口：`#[no_mangle] fn android_main(app: AndroidApp)`（`extern "Rust"`，`android-activity` 按此符号 dlsym），内部用 `android-activity` 建 `EventLoop`，与桌面共享 `App` 状态机
- 构建：GitHub Actions 线上跑 `cargo-ndk` 交叉编译 `.so` + `aapt2`/`zipalign`/`apksigner` 出 APK（本地不装 SDK/NDK/JDK）
- 呈现：P1 仍走 egui_glow + GLES；P2 切到 `ANativeWindow_lock` 直写 Surface（不碰 GL/EGL，GLES2 老机也通）

### 12.2 体积

- UPX **不能用于 `.so`**（Android 加载器与商店都拒绝压缩过的 `.so`）
- APK 预估：arm64 单 ABI **8~10 MB**；多 ABI 通用包 20~30 MB（建议只发 arm64 + armeabi-v7a）

### 12.3 跨端限制（要提前接受）

| 项 | 结论 |
|---|---|
| 字体 | Android 只有 Noto Sans CJK，字宽与 Windows 的宋体/游明朝不同 → **断行结果不同，页码不同** |
| 同步策略 | 只同步"章节 + 百分比"，**不按页号同步** |
| 输入法 | egui 在 Android 的中文 IME 候选框定位有历史坑，搜索框/书签命名要实测 |
| 触摸 | §9.6 的手势参数可直接复用（0.35 s / 4 px） |
| 系统字体 | `fontdb::Database::load_system_fonts()` 在 Android 上是空实现，必须走 `platform::font_db()` 的 `/system/fonts` 兜底，否则一个字都画不出来 |

### 12.4 平台抽象（P1 已落地）

```rust
pub trait Presenter {
    fn size(&self) -> (u32, u32);
    fn present(&mut self, surface: &cpu::CpuSurface, dirty: cpu::Rect) -> bool;
}
```

| 模块 | 内容 |
|---|---|
| `platform::cpu` | `CpuSurface`（预乘 RGBA8888 整帧缓冲）+ `Rect` 脏区累积/并集/裁剪；上屏只提交脏区 |
| `platform::android` | `ANativeWindow_lock` / `unlockAndPost` 直写，自带 stride 对齐与 lock 放大后的重绘 |
| `platform::desktop` | softbuffer 直写窗口（`0RGB`，预乘丢 alpha 等价于与黑底合成） |
| `budget` | 档位化内存上限（桌面 / 安卓高端 / 安卓低端），桌面档与旧常量一致 |
| `paths` | 数据目录：桌面 = exe 目录，安卓 = `internal_data_path()` |

上层（`app.rs` / `reader/` / `render/`）**不认识平台**。P2 的接线顺序：先桌面 softbuffer（本机可验），再安卓 ANativeWindow。

---

## 13. 里程碑与验收

| 阶段 | 内容 | 验收 |
|---|---|---|
| **M0** | 骨架：winit + egui_glow 窗口，画一块 tiny-skia 纹理 | 窗口出图；`measure.ps1` 报出未压缩/UPX 体积；未压缩 ≤ 7.5 MB |
| **M1** | EPUB 解析：OPF/NCX/spine + `text/` 全管线；CLI 子命令 `sumire --dump x.epub` 打印统计（字符数/行数/ruby 数/图片数） | `test_all.epub` 的 ruby 数与 Python 版一致（±0）；`src_map` 长度 == 字符数 |
| **M2** | 排版 + 渲染：单章 → `Vec<Line>` → Pixmap → 屏幕，可滚动 | 2 万字章节首排 < 300 ms；滚动帧 < 16 ms；ruby/傍点位置与 Python 版截图目视一致 |
| **M3** | 阅读交互：三模式、无缝切换、边缘热区、选区、页码、滚动条 | 中段反复切换 ≥ 10 轮，视口 y 零漂移；长按不翻页、拖拽出选区；页首留白 = 14 px |
| **M4** | UI 壳：书架、目录、顶底栏、设置、进度持久化 | 冷启动 < 1.5 s；书架 100 本滚动流畅；退出重进进度一致 |
| **M5** | 安卓：交叉编译 + APK 跑起来 | arm64 APK 可安装、可翻页、可滚动；APK ≤ 10 MB |
| **M6** | 打磨：体积、启动、性能、图标 | UPX 后 ≤ 2.5 MB；无内存泄漏（10 万字滚动 10 分钟内存稳定） |

---

## 14. 已知风险与待验证项

| 风险 | 影响 | 预案 |
|---|---|---|
| tiny-skia 字形 AA 与 GDI/Tk 观感差异（字形偏细） | 视觉不一致 | 光栅时加 0.25 px 位移 + 必要时对 `Path` 做轻微加粗；保留"字重补偿"开关 |
| egui / egui-winit / egui_glow 版本 API 变动 | 编译失败 | 三者版本号必须一致；锁死到当时 crates.io 的一组可用组合 |
| `egui default-features` 忘记关 | +1 MB 字体 | CI/`measure.ps1` 里加体积断言 |
| UPX 触发杀软 | 用户流失 | 同时发 `sumire_clean.exe`（不压缩） |
| `fontdb` 全系统字体扫描慢 | 首帧延迟 | 后台线程扫描 + 首帧先用内置回退族名列表（不打包字体） |
| 中文 IME（Android）候选框错位 | 无法输入 | 搜索框先用系统对话框兜底 |
| 页码跨端不一致 | 用户困惑 | 只同步百分比（§12.3） |
| 大章节（10 万字）内存 | 行盒膨胀 | 章节内分块排版（`layout_iter` 分块语义保留），只保留当前章 + LRU 1 章 |

---

## 15. 施工顺序建议（给下一个对话）

1. 先读 `C:\GitHub\sesame-to-ruby\reader_view.py` 的 `build_reader_view` 与 `LayoutEngine`，把 §5/§6 的结构体与方法签名一一对应落地（这是最难但最"可搬"的部分，纯计算无 UI）。
2. `text/` 管线先做 CLI 验证（M1），**不要**等 UI 做完再验，否则 ruby 错位很难定位。
3. `render/` 先做一个"整章渲染成一张长图导出 png"的调试命令，用肉眼和 Python 版截图对比，再上交互。
4. 交互层（§8）最后做，但 §8.4 的四条硬约束一开始就要按此设计，**不要先做"重排再回位"的方案**。
5. UI 壳（§9）可与交互并行，egui 部分彼此独立。
---

## 16. 优先级调整（用户指定，覆盖 §13 顺序）

用户明确要求：**先把「阅读区 1:1 复刻」跑通，再补书架等外围**；且首版就要三个入口能力。

### 16.1 里程碑重排

| 顺序 | 内容 | 对应原阶段 |
|---|---|---|
| P1 | 阅读区 1:1 复刻（解析 + 排版 + 渲染 + 三模式 + 无缝切换 + 选区） | M0~M3 |
| P2 | 拖入 EPUB 直接读取 | 新增 |
| P3 | 中间点按弹出左侧目录树（ireader 风格） | 新增 |
| P4 | 顶栏 / 底栏 / 设置 / 进度持久化 | M4 |
| P5 | 书架 | M4 后半 |
| P6 | 安卓 | M5 |

### 16.2 拖入 EPUB 直接读取

- winit 拖放事件 `WindowEvent::DroppedFile` → 后缀 `.epub` → 打开并**直接进阅读区**（跳过书架）
- 拖入悬停反馈：整窗描边高亮 + 中央提示「松开以打开」
- 多文件拖入：只取第一个 `.epub`，其余忽略并提示
- 命令行 `sumire <path.epub>` 同样直达阅读区
- 非 epub（zip / mobi / pdf）：提示不支持，不崩溃
- Android：接收 `ACTION_VIEW` / `ACTION_SEND` 的 `content://` URI（经 ContentResolver 读流）

### 16.3 中间点按 → 左侧目录树抽屉（抄 ireader 左侧目录树）

- 触发：视口**中央区**（排除左右边缘热区）短按 → 弹出左侧目录抽屉；再次点中央或点抽屉外 → 收起
- 抽屉规格：
  - 宽度 240~280 px（可拖 200~400），从左侧滑入，动画 180~220 ms ease-out
  - 半透明遮罩覆盖阅读区（点遮罩关闭）
  - 顶部「目录」标题 + 关闭按钮
  - 树形层级缩进 16 px/级；当前章高亮（accent 色 + 左侧 3 px 竖条）
  - 折叠状态持久化（`expanded_ids`），默认展开当前章路径
  - 点条目 → 跳到该章首并收起抽屉
  - 抽屉内可滚轮滚动，滚动条沿用 §8.6 隐藏式风格
- 冲突处理：中央短按优先判目录；翻页仍只在左右 40~72 px 热区生效
- 判定阈值与 §8.5 共用：`< 0.35 s 且位移 ≤ 4 px` 才算短按