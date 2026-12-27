# sumire-epub-rs

> **此项目为 AI 自动迭代的 EPUB 阅读器·纯 CPU 渲染 Demo，没打算完善阅读体验，没有更新计划。**

Rust 编写的 EPUB 阅读器：**自研排版 / 渲染引擎，主线程 CPU 直接绘制**，不依赖 GPU 与任何第三方 UI 框架，Windows 单 exe（UPX 后 ≈1.9 MB）+ Android APK。交互与界面按参考阅读器手册 1:1 复刻。

> 设计沿革见 [SPEC.md](./SPEC.md)（最初施工图纸，其中 egui 方案已废弃，UI 全部由自研引擎直绘）。

---

## 1. 功能概览

| 模块 | 内容 |
|---|---|
| 书架 | 3 列网格、封面等比完整显示 + 自适应描边、文件夹（拖入/拖出/合并/剩一本自动解散）、长按浮起防误触、编辑态底图快照、拖动落位即时刷新、文件夹已选数量徽标、PC 拖入文件夹 |
| 阅读 | 仿真翻页（纵向卷轴剥页）、点击/拖动翻页、边缘热区、页脚页码·时间·电量、页眉章节名、书签角标 |
| 划线笔记 | 长按选区 + 放大镜、按线热区、划线颜色样式、笔记弹窗可拖动、防误触抖动期、原文随笔记本地保存（支持 ruby 注音显示）、列表长按删除 |
| 目录 | 侧边抽屉（书签 / 划线笔记 / 目录三页签）、层级折叠、章节跳转、滚动条渐隐可拖动、列表命中按内容区裁切防误触页签 |
| 链接跳转 | 章节页码浮窗 5 秒自动消失、带返回 |
| 设置 | 排版（字号/行距/缩进/段距/页边距）、界面缩放、夜间主题、亮度条、无边框化、置顶、翻页动画开关 |
| 数据 | `settings.txt` + `data.txt`（分节统一存储、原子写入、旧零散 txt 自动迁移）、备份/还原（按日期时间到秒命名，兼容旧备份）、进度记忆、页码缓存、封面索引缓存（稳定数字索引，不用文件名） |
| 导入 | 目录扫描、智能导入（媒体索引）、已导入标记防重复、长书名/特殊符号安全 |
| 平台 | Windows（无边框/置顶/窗口位置记忆）、Android（公共目录日志、存储权限、低色深上屏适配） |

**性能原则**：UI、排版、绘制全部在主线程顺序执行，无锁、无数据竞争、无每帧系统调用；静态页面零持续 CPU 占用；排版视口 0.5px 归整保证页码缓存签名稳定；拒绝用旧数据兜底掩盖重算问题。

### 线程模型

- **单线程**（主线程）：窗口事件、App 状态机、排版引擎、页面光栅与上屏——严格顺序执行，结果确定、不会互相踩踏。
- **少量后台线程**（只做离屏重活，结果回传主线程）：
  - 插图解码线程池（按核数 1~3 条 + 优先级队列，近页优先，大图解码不占 UI 帧）
  - 整页插图 Lanczos 重采样（按行切块并行，仅大图）
  - 封面缩略图解码、章节预取、导入扫描

---

## 2. 平台支持

| 平台 | 支持范围 | 说明 |
|---|---|---|
| Windows | 10 / 11 x64 | 便携式单 exe，数据目录 = exe 所在目录 |
| Android | **5.0（API 21）及以上** | arm64-v8a / armeabi-v7a / x86_64 |

Android 版本下限的依据：

- **NDK r27 最低支持 API 21**：低于 5.0 没有官方工具链可编，这是硬下限；
- **API 21 起 arm64-v8a 才存在**（64 位 ABI 随 Android 5.0 引入），再往下只剩 32 位；
- **默认构建 minSdk 23（Android 6.0）**：6.0 起统一运行时权限模型，存储权限弹窗行为标准化，覆盖绝大多数在用设备；需要覆盖 5.x 老机时，CI 手动触发可选 minSdk 21 出包；
- targetSdk 33：按主流应用商店对 targetSdk 的要求对齐，同时适配 Android 10+ 分区存储（大文件走「所有文件访问」授权）。

---

## 3. 本地构建

### Windows（exe）

```powershell
cargo build --release --bin sumire        # O3
# UPX 压缩（可选，≈1.9 MB）：
upx --best --lzma -q -f -o .\dist\sumire.exe .\target\release\sumire.exe
Copy-Item .\target\release\sumire.exe .\dist\sumire_clean.exe
```

测试与 UI 回归：

```powershell
cargo test --locked --all-targets -j 1                 # 单元测试
cargo build --bin sumire -j 1
.\target\debug\sumire.exe --uitest .\shots_xxx         # 231 项 UI 断言
```

### Android（APK）

```bash
cargo ndk --platform 23 -t arm64-v8a -t armeabi-v7a -t x86_64 \
  -o android/lib build --release --lib --locked
```

APK 打包（aapt2 + zip + zipalign + apksigner，分 universal / 单 ABI 四个包）完整流程见 `.github/workflows/android.yml`，本地手工打包直接照抄该脚本。

### 数据目录

exe/APK 所在目录即数据目录：`settings.txt`（用户设置）、`data.txt`（分节保存书库/外部引用/文件夹/阅读进度/页码缓存/书签/划线笔记，带版本头与原子写入；旧版 `library.txt`、`refs.txt`、`folders.txt`、`progress.txt`、`pages.txt`、`bookmarks.txt`、`highlights.txt` 首次启动自动合并迁移）、`covers/`（封面缓存）、`backup/`（备份）、`log/`（日志）。

---

## 4. GitHub Actions（全部手动触发）

日常 push 不消耗 runner；需要出包时到 **Actions 页 → Run workflow**。

| workflow | 产物 |
|---|---|
| `windows` | `sumire-windows-x64`（未压缩 exe）、`sumire-windows-x64-upx`（UPX 压缩 exe） |
| `android` | universal APK、单 ABI APK×3（arm64-v8a / armeabi-v7a / x86_64）、.so 符号表 |
| `release` | 一键发版（见下） |

### release：一键发版

填版本号（`0.1.3` 或 `v0.1.3`，自动补 `v` 前缀）→ 复用上面两个构建流程 → 全部成功后打**注释标签** → 创建 GitHub Release 并挂 7 个附件：

- `sumire-vX-windows-x64.exe` / `sumire-vX-windows-x64-upx.exe`
- `sumire-vX-android-universal.apk` / `sumire-vX-android-arm64.apk` / `sumire-vX-android-armv7.apk` / `sumire-vX-android-x86_64.apk`
- `sumire-vX-android-symbols.zip`（带符号表 .so，崩溃还原用）

标签已存在会直接报错终止；任一平台构建失败则不发布。

### APK 架构后缀说明

| 后缀 | ABI | 适用 |
|---|---|---|
| `arm64` | arm64-v8a | 64 位手机（主流，推荐） |
| `armv7` | armeabi-v7a | 32 位老机型 |
| `universal` | 三种全带 | 不确定设备时任意安装，体积最大 |
| `x86_64` | x86_64 | 模拟器（AVD / MuMu 等）与少数 x86 平板 / Chromebook |

### 安卓签名

配置 Secrets 后用固定密钥签名（可覆盖安装）：`ANDROID_KEYSTORE_BASE64` / `ANDROID_KEYSTORE_PASS` / `ANDROID_KEYSTORE_ALIAS`。未配置时用临时密钥构建并告警，那种包不要用于覆盖安装。

---

## 5. 版本说明

版本号：`v0.1.x`（开发期），首个正式 Release 建议 `v0.1.0`。

| 日期 | 内容 |
|---|---|
| 12-18~19 | CPU 排版引擎雏形、预载、排版性能与内存优化 |
| 12-20~21 | 设置面板、划线体系、两端对齐、逻辑重构 |
| 12-22 | 全面转 CPU 直绘路线；安卓交叉编译打通（NDK/aapt2/签名）；导入改按路径登记；备份/还原；CI 拆分 app/桌面双流水线 |
| 12-23 | 安卓修复：ttf-parser loca 溢出导致正文空白、存储权限自动弹窗、公共目录日志、导入闪退、翻页白闪；**去 egui 化**，UI 迁移到自研引擎直绘 |
| 12-25 | 按参考阅读器手册整体重构：书架/文件夹 1:1、仿真翻页纵向卷轴、设置三页面板、夜间主题、无标题栏窗口；性能清理（静态页零占用、封面索引缓存） |
| 12-26 | 页码缓存根因修复（视口 0.5px 归整 + 开书视口不再依赖被 take 的 gfx，签名恒定命中，开书第一帧即显总页数）；返回书架进度落盘修复；CI 双流水线改手动触发 + exe 双版本（UPX/未压缩）；新增 `release` 一键发版；APK 按 ABI 拆分 |
| 12-27 | 书架拖拽防误触与编辑态性能/视觉修复（浮起门槛、落位即时刷新、取消文件夹选中、选中数量徽标、画圈零持续重绘）；详情多本平滑切换动画；侧边栏配色改由主题主色派生、书签改章节标题、时间精确到分钟、笔记原文本地保存/ruby 显示/旧数据回填、长按删除、修复页签误触、导出笔记统一暖红；改名输入修复与选字拖动柄；`settings.txt` + `data.txt` 统一存储迁移；EPUB 封面回退/章节占位标题/多行 `<br>` 修复；翻页动画按显示器刷新率自适应（60~145Hz）、跟手拖动统一帧节拍、松手 Hermite 速度连续补完、滑动翻页去掉多余整屏填底色 |

1. 确认本地构建、`cargo test`、`--uitest` 全绿；
2. Actions → **release** → Run workflow，填版本号；
3. 检查 Releases 页附件与自动生成的提交说明。

---

## 6. 目录结构

```
src/
  app/        应用外壳、页面（书架/阅读/设置/导入）、App 状态
  epub/       容器解析（zip + OPF/NCX/nav）
  layout/     排版引擎（ruby 注音、行盒、分页）
  reader/     阅读器核心（翻页、缓存、签名）
  render/     自研直绘引擎（光栅、字形、三角形贴图、后台解码）
  text/       文本处理
  ui/         控件与面板绘制
  platform/   Windows / Android 平台层
  cli.rs      --uitest / --shot 等测试入口
android/      AndroidManifest、资源、打包脚本
.github/      CI：windows / android / release
dist/         本地发布产物（不入库）
```
