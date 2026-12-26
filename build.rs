//! 构建脚本：把 `assets/icon.ico` 作为 PE 资源嵌进 Windows 可执行文件，
//! 这样资源管理器里看到的是堇花图标，而不是通用 exe 图标。
//!
//! - `*-pc-windows-gnu`：用 mingw 的 `windres`（通过 `gcc --print-prog-name=windres` 定位）
//! - `*-pc-windows-msvc`：用 Windows SDK 的 `rc.exe`（在 `Windows Kits\10\bin` 下查找）
//! - 找不到工具就安静跳过，不影响构建；安卓等非 Windows 目标直接返回。

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_default());
    let ico = manifest.join("assets").join("icon.ico");
    if !ico.is_file() {
        return;
    }

    let rc = out.join("sumire_icon.rc");
    // 资源脚本里的路径统一用正斜杠
    let ico_s = ico.to_string_lossy().replace('\\', "/");
    if std::fs::write(&rc, format!("1 ICON \"{ico_s}\"\n")).is_err() {
        return;
    }

    // 1) GNU 工具链：windres → COFF 对象
    if let Some(windres) = find_windres() {
        let obj = out.join("sumire_icon.o");
        let ok = Command::new(&windres)
            .arg("-i")
            .arg(&rc)
            .arg("-o")
            .arg(&obj)
            .arg("-O")
            .arg("coff")
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok && obj.is_file() {
            println!("cargo:rustc-link-arg-bins={}", obj.display());
            return;
        }
    }

    // 2) MSVC 工具链：rc.exe → .res（link.exe 可直接链接）
    if let Some(rc_exe) = find_rc() {
        let res = out.join("sumire_icon.res");
        let ok = Command::new(&rc_exe)
            .arg("/nologo")
            .arg("/fo")
            .arg(&res)
            .arg(&rc)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok && res.is_file() {
            println!("cargo:rustc-link-arg-bins={}", res.display());
        }
    }
}

/// 找 windres：先问 gcc，再扫 PATH。
fn find_windres() -> Option<PathBuf> {
    if let Ok(o) = Command::new("gcc").arg("--print-prog-name=windres").output() {
        if o.status.success() {
            let p = PathBuf::from(String::from_utf8_lossy(&o.stdout).trim());
            if p.is_file() {
                return Some(p);
            }
        }
    }
    for name in ["windres", "x86_64-w64-mingw32-windres"] {
        if let Some(p) = search_path(name) {
            return Some(p);
        }
    }
    None
}

/// 找 MSVC 的 rc.exe：常见于 Windows Kits 10 的 bin\<ver>\x64 下。
fn find_rc() -> Option<PathBuf> {
    if let Some(p) = search_path("rc") {
        return Some(p);
    }
    let kits = std::env::var("ProgramFiles(x86)")
        .or_else(|_| std::env::var("ProgramFiles"))
        .unwrap_or_else(|_| "C:\\Program Files (x86)".to_string());
    let bin = Path::new(&kits).join("Windows Kits").join("10").join("bin");
    let mut vers: Vec<PathBuf> = std::fs::read_dir(&bin)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    vers.sort();
    for v in vers.iter().rev() {
        for arch in ["x64", "x86"] {
            let c = v.join(arch).join("rc.exe");
            if c.is_file() {
                return Some(c);
            }
        }
    }
    None
}

fn search_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for suffix in ["", ".exe"] {
            let p = dir.join(format!("{name}{suffix}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}