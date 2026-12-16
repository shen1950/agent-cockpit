#!/usr/bin/env python3
"""AgentCockpit 残留产物清理：旧 exe 备份 / debug 编译产物 / 旧验收包 / 调试草稿。

默认 dry-run，加 --apply 才真正删除。所有被删文件写入 MANIFEST（含大小、mtime），
便于事后核对；内容本身不可恢复，但除 _scratch 外均可由源码重新生成。

保留策略：
  bin/*.bak-*        -> 最新 2 个 AgentCockpit exe 备份 + 含 before-raccoon 的里程碑备份
                        codex-shared-resume 备份留最新 2 个
  target/release/    -> 不动（deploy.ps1 从这里取 agent-cockpit.exe）
  target/debug/      -> 全删
"""

import json
import shutil
import sys
from datetime import datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
APPLY = "--apply" in sys.argv

# 明确的整目录删除目标
DIR_TARGETS = [
    "src-tauri/target/debug",
    "release-private",
]

# _scratch 下保留的日期目录（近 3 天），其余清掉
SCRATCH_KEEP = {"2026-12-06", "2026-12-05", "2026-12-03"}

# 根目录一次性草稿
FILE_TARGETS = [
    "_dbg.js",
    "_dbg2.js",
    "_dbg3.js",
    "_paste_parser.js",
    "_ci_intl_smoke.cjs",
    "_real_keys.png",
    "_real_zoom.png",
    "_zoom_row.png",
    "_zoom_site.png",
    "bin/debug.log",
    "src-tauri/Cargo.toml.bak-20261011-indexmap-std",
]


def size_of(p: Path) -> int:
    if p.is_file():
        return p.stat().st_size
    total = 0
    for f in p.rglob("*"):
        try:
            if f.is_file():
                total += f.stat().st_size
        except OSError:
            pass
    return total


def main():
    plan = []  # (path, kind, bytes)
    keep = []  # 明确保留，仅打印

    # --- bin 下的 exe 备份：按修改时间排序 ---
    bin_dir = ROOT / "bin"
    if bin_dir.is_dir():
        app_baks = sorted(
            [p for p in bin_dir.glob("AgentCockpit.exe.bak-*") if p.is_file()],
            key=lambda p: p.stat().st_mtime,
            reverse=True,
        )
        keep_app = set()
        # 最新 2 个
        for p in app_baks[:2]:
            keep_app.add(p.name)
        # 里程碑备份（含 before-raccoon 的）
        for p in app_baks:
            if "before-raccoon" in p.name:
                keep_app.add(p.name)
        for p in app_baks:
            if p.name in keep_app:
                keep.append(p)
            else:
                plan.append((p, "old-exe-backup", p.stat().st_size))

        adapter_baks = sorted(
            [p for p in bin_dir.glob("codex-shared-resume.exe.bak-*") if p.is_file()],
            key=lambda p: p.stat().st_mtime,
            reverse=True,
        )
        for p in adapter_baks[:2]:
            keep.append(p)
        for p in adapter_baks[2:]:
            plan.append((p, "old-adapter-backup", p.stat().st_size))

    # --- 整目录 ---
    for rel in DIR_TARGETS:
        p = ROOT / rel
        if p.exists():
            plan.append((p, "build-artifacts", size_of(p)))

    # --- _scratch/archive 全清 + 旧日期目录 ---
    scratch = ROOT / "_scratch"
    if scratch.is_dir():
        arch = scratch / "archive"
        if arch.is_dir():
            plan.append((arch, "scratch-archive", size_of(arch)))
        for d in scratch.iterdir():
            if not d.is_dir() or d.name == "archive":
                continue
            if d.name not in SCRATCH_KEEP:
                plan.append((d, "scratch-old", size_of(d)))

    # --- 单文件 ---
    for rel in FILE_TARGETS:
        p = ROOT / rel
        if p.exists():
            plan.append((p, "draft-or-log", size_of(p)))

    total = sum(b for _, _, b in plan)
    print(f"{'APPLY' if APPLY else 'DRY-RUN'}  待删除 {len(plan)} 项，合计 {total / 1024**3:.2f} GB\n")
    for p, kind, b in sorted(plan, key=lambda x: -x[2]):
        rel = p.relative_to(ROOT).as_posix()
        print(f"  [{kind:20s}] {b / 1024**2:9.1f} MB  {rel}")

    print("\n保留：")
    for p in keep:
        print(f"  {p.relative_to(ROOT).as_posix()}  ({p.stat().st_size / 1024**2:.1f} MB)")

    if not APPLY:
        print("\n未做任何改动。确认后加 --apply 执行。")
        return

    manifest = {
        "created": datetime.now().isoformat(timespec="seconds"),
        "root": str(ROOT),
        "freed_bytes": total,
        "items": [],
    }
    errors = []
    for p, kind, b in plan:
        entry = {
            "path": p.relative_to(ROOT).as_posix(),
            "kind": kind,
            "bytes": b,
        }
        try:
            if p.is_dir():
                shutil.rmtree(p)
            else:
                p.unlink()
            entry["status"] = "removed"
        except Exception as e:  # noqa: BLE001
            entry["status"] = f"failed: {e}"
            errors.append(entry)
        manifest["items"].append(entry)

    out = ROOT / "_scratch" / f"cleanup-manifest-{datetime.now():%Y%m%d-%H%M%S}.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8")

    print(f"\n完成：{len(plan) - len(errors)}/{len(plan)} 项已删除，释放 {total / 1024**3:.2f} GB")
    if errors:
        print(f"失败 {len(errors)} 项：")
        for e in errors:
            print(f"  {e['path']} -> {e['status']}")
    print(f"MANIFEST: {out.relative_to(ROOT).as_posix()}")


if __name__ == "__main__":
    main()
