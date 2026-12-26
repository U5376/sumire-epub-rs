#!/usr/bin/env python3
"""清理 target/{debug,release}/build 里同一个 crate 的历史 build 目录。

Cargo 的 build 目录结构是：
    target/<profile>/build/<crate名>/<hash>/        ← 每次换特性/rustc/依赖版本就多一个 hash
        out/  fingerprint/  output  ...
所以旧产物不是按 crate 名累加的，而是堆在每个 crate 目录下面的多个 hash 子目录里
（windows-sys 这种 build script 重的库，一个 hash 能占几十上百 MB）。

规则：对 target/<profile>/build 下每个 crate 目录，把它的 hash 子目录按时间
（目录及其中文件的最新 mtime）从新到旧排序，只保留最近 keep 个（默认 2，
最新的是正在用的，第二份是上一轮构建、留着方便对比/回退排查），更早的整棵删掉。
target 下其它任何内容（deps/incremental/可执行文件/书……）一概不动。

用法（在项目根目录）：
    python clean_target.py --dry-run       # 只看会删什么
    python clean_target.py                 # 真删（默认每个 crate 留最近 2 个）
    python clean_target.py --keep 1        # 每个 crate 只留最新 1 个
    python clean_target.py --profiles release
"""

from __future__ import annotations

import argparse
import os
import shutil
import sys
import time
from pathlib import Path


def human(n: float) -> str:
    for unit in ("B", "KB", "MB", "GB", "TB"):
        if abs(n) < 1024 or unit == "TB":
            return f"{n:.1f} {unit}" if unit != "B" else f"{int(n)} B"
        n /= 1024
    return f"{n:.1f} TB"


def hash_dir_info(d: Path) -> tuple[float, int]:
    """返回 (最新 mtime, 总字节)。只下探两层：hash 目录自身 + 一级子项 + out/、fingerprint/ 里的文件名。"""
    newest = 0.0
    size = 0
    try:
        newest = d.stat().st_mtime
        for e in os.scandir(d):
            try:
                newest = max(newest, e.stat(follow_symlinks=False).st_mtime)
                if e.is_dir(follow_symlinks=False):
                    for f in os.scandir(e.path):
                        try:
                            st = f.stat(follow_symlinks=False)
                            newest = max(newest, st.st_mtime)
                            if f.is_file(follow_symlinks=False):
                                size += st.st_size
                        except OSError:
                            pass
                elif e.is_file(follow_symlinks=False):
                    size += e.stat(follow_symlinks=False).st_size
            except OSError:
                pass
    except OSError:
        pass
    return newest, size


def main() -> int:
    ap = argparse.ArgumentParser(description="清理 target/<profile>/build/<crate>/ 里旧的 hash 构建目录")
    ap.add_argument("--target", default=None, help="target 目录，默认脚本旁边的 target/")
    ap.add_argument("--profiles", default="debug,release", help="profile，逗号分隔，默认 debug,release")
    ap.add_argument("--keep", type=int, default=2, help="每个 crate 保留最近几个 hash 目录，默认 2")
    ap.add_argument("--dry-run", action="store_true", help="只列出，不删除")
    args = ap.parse_args()
    if args.keep < 1:
        print("--keep 至少为 1", file=sys.stderr)
        return 2

    here = Path(__file__).resolve().parent
    target = Path(args.target).resolve() if args.target else here / "target"
    if not target.is_dir():
        print(f"找不到 target 目录: {target}")
        return 1

    total_removed = 0
    total_bytes = 0
    total_failed = 0

    for prof in [p.strip() for p in args.profiles.split(",") if p.strip()]:
        root = target / prof / "build"
        if not root.is_dir():
            continue
        crate_dirs = [e for e in root.iterdir() if e.is_dir() and not e.is_symlink()]
        prof_old: list[tuple[float, int, Path, str]] = []  # (mtime, size, path, crate)
        prof_keep_bytes = 0
        prof_total_bytes = 0
        for cdir in crate_dirs:
            try:
                subs = [s for s in cdir.iterdir() if s.is_dir() and not s.is_symlink()]
            except OSError:
                continue
            if not subs:
                continue
            infos = []
            for s in subs:
                t, sz = hash_dir_info(s)
                infos.append((t, sz, s))
                prof_total_bytes += sz
            infos.sort(key=lambda x: x[0], reverse=True)  # 新的在前
            keep = infos[: args.keep]
            prof_keep_bytes += sum(x[1] for x in keep)
            for t, sz, s in infos[args.keep:]:
                prof_old.append((t, sz, s, cdir.name))

        old_bytes = sum(x[1] for x in prof_old)
        print(f"\n== target/{prof}/build")
        print(f"   crate {len(crate_dirs)} 个, 合计 {human(prof_total_bytes)}")
        print(f"   保留（每个 crate 最近 {args.keep} 个）: {human(prof_keep_bytes)}")
        print(f"   待删旧 hash 目录 {len(prof_old)} 个 / {human(old_bytes)}")
        if prof_old:
            # 按 crate 汇总，列出占空间最多的
            by_crate: dict[str, list[float]] = {}
            for _t, sz, _s, name in prof_old:
                b = by_crate.setdefault(name, [0, 0.0])
                b[0] += 1
                b[1] += sz
            print("   占用最多的 crate：")
            for name, (cnt, sz) in sorted(by_crate.items(), key=lambda kv: -kv[1][1])[:10]:
                print(f"     {human(sz):>10}  {cnt:2d} 个旧 hash  {name}")

        if args.dry_run:
            continue
        for _t, sz, s, name in prof_old:
            try:
                shutil.rmtree(s)
                total_removed += 1
                total_bytes += sz
            except OSError as ex:
                total_failed += 1
                if total_failed <= 5:
                    print(f"   删除失败 {name}/{s.name}: {ex}", file=sys.stderr)

    if args.dry_run:
        print(f"\n[dry-run] 未删除任何文件。去掉 --dry-run 再执行。")
    else:
        print(f"\n完成：共删除 {total_removed} 个旧 build 目录，释放 {human(total_bytes)}"
              + (f"；{total_failed} 个失败/被占用" if total_failed else ""))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())