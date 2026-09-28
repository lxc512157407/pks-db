#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
规约 ↔ 实现 自动漂移检测 (SPEC_IMPL_MAP drift detector)

背景
----
`docs/formal-verification/SPEC_IMPL_MAP.md` 把每条 TLA+ 规约的
变量/动作/不变量 字段级对应到生产源码的函数/状态/守卫。
该文档由人工维护，一旦有人重命名/删除被引用的生产符号（或规约文件），
文档就会与实现**静默漂移**——而 TLC 重跑（formal-verification.yml 的路径触发）
只关心规约能否通过，并不会发现"文档指向的代码已不存在"。

本脚本闭合这一盲区：
  1. 解析文档里的 `crates/.../*.rs` 引用 → 校验文件仍存在
  2. 解析文档里的 snake_case 生产符号（如 `renew_lease`、`in_safe_window`）
     → 校验该符号在对应 crate 源码中仍可命中（word-boundary grep）
  3. 解析 `## N. \`X.tla\` ↔ \`impl.rs\`` 章节头 → 校验规约 .tla 与实现文件都在
输出可读报告，发现任一漂移则退出码非 0（供 CI 拦截）。

设计原则（对齐项目"铁律 13 诚实"）：找不到=漂移（fail），绝不静默放过。

用法
----
  python3 scripts/spec-impl-drift-check.py [--root <repo-root>] [--map <path>]
"""

import argparse
import glob
import os
import re
import sys

# 章节头：## N. `Spec.tla` ↔ `crates/.../impl.rs`（impl 可能带后缀散文，
# 也可能有多个 `.rs` 引用，如 ElectionPreVote 章节）。
# spec 允许 `*` 通配（如 `ElectionPreVote*.tla`）。
HEADER_RE = re.compile(r"^##\s+\d+\.\s+`(?P<spec>[^`]+\.tla)`")

# 文件引用：反引号包裹的 crates/.../*.rs（行内任意位置，含章节头内多个）
FILE_REF_RE = re.compile(r"`(crates/[^`]+\.rs)`")

# 实现侧符号识别：强制包含下划线（snake_case）。
# 理由：本文档规约侧符号为 TLA+ 风格（CamelCase/PascalCase，无下划线，
# 如 `currentTerm` / `LeaseReadSafety` / `QuorumIntersection`），实现侧为 Rust
# snake_case（如 `renew_lease` / `in_safe_window` / `decide_read_mode`）。
# 以下划线为硬阈可零误报地排除规约侧 token。可选后缀：<...> / () / ::Type。
IMPL_SYMBOL_RE = re.compile(
    r"`([a-z][a-z0-9_]*_[a-z0-9_]*(?:<[^`]*>)?(?:\(\))?(?:::[A-Za-z_][A-Za-z0-9_]*)*)`"
)


def collect_from_map(map_path: str):
    """返回 (headers, file_refs, symbols) 三个去重列表。
    headers: list of (spec_tla_glob, [impl_files])；impl 章节可含多个 .rs 引用。
    """
    headers = []  # (spec_glob, [impl_file, ...])
    file_refs = set()
    symbols = set()
    with open(map_path, "r", encoding="utf-8") as fh:
        for line in fh:
            stripped = line.strip()
            m = HEADER_RE.match(stripped)
            if m:
                spec = m.group("spec").replace("*", "")  # 去通配，便于 glob 校验
                impls = FILE_REF_RE.findall(line)
                headers.append((spec, impls))
                for im in impls:
                    file_refs.add(im)
            # 行内（含非章节头行）的 .rs 引用也收集
            for fm in FILE_REF_RE.findall(line):
                file_refs.add(fm)
            for sm in IMPL_SYMBOL_RE.findall(line):
                symbols.add(sm.rstrip("()").split("<")[0])
    return headers, sorted(file_refs), sorted(symbols)


def find_symbol(token: str, crate_root: str) -> bool:
    """在 crate 源码树里 word-boundary 命中 token 即视为存在。"""
    pat = re.compile(r"\b" + re.escape(token) + r"\b")
    for dirpath, _, files in os.walk(crate_root):
        # 跳过测试/基准/第三方目录，避免误命中测试桩
        if any(seg in dirpath for seg in ("/target/", "/tests/", "/benches/", "/examples/")):
            continue
        for fn in files:
            if not fn.endswith(".rs"):
                continue
            fp = os.path.join(dirpath, fn)
            try:
                with open(fp, "r", encoding="utf-8", errors="ignore") as fh:
                    for ln in fh:
                        if pat.search(ln):
                            return True
            except OSError:
                continue
    return False


def crate_of(path: str) -> str:
    """crates/pks-foo/src/... -> crates/pks-foo"""
    parts = path.split("/")
    if parts[0] == "crates" and len(parts) >= 3:
        return os.path.join("crates", parts[1])
    return "crates"


def main() -> int:
    ap = argparse.ArgumentParser(description="SPEC_IMPL_MAP drift detector")
    ap.add_argument("--root", default=os.getcwd(), help="repo root")
    ap.add_argument(
        "--map",
        default=os.path.join("docs", "formal-verification", "SPEC_IMPL_MAP.md"),
        help="path to SPEC_IMPL_MAP.md",
    )
    args = ap.parse_args()

    root = os.path.abspath(args.root)
    map_path = args.map if os.path.isabs(args.map) else os.path.join(root, args.map)
    if not os.path.isfile(map_path):
        print(f"[FAIL] 对照文档不存在: {map_path}", file=sys.stderr)
        return 2

    headers, file_refs, symbols = collect_from_map(map_path)

    problems = []
    print("=== SPEC_IMPL_MAP 漂移检测 ===")
    print(f"文档: {map_path}")
    print(f"章节: {len(headers)} | 文件引用: {len(file_refs)} | 符号: {len(symbols)}")
    print()

    # 1) 章节头：规约（glob）+ 实现 双方存在性
    print("-- 章节头（规约 ↔ 实现）--")
    for spec_glob, impls in headers:
        # spec 用 glob 校验（ElectionPreVote*.tla 等多文件章）
        spec_dir = os.path.join(root, "docs", "formal-verification")
        spec_hits = glob.glob(os.path.join(spec_dir, spec_glob))
        spec_ok = len(spec_hits) > 0
        for impl in impls:
            impl_ok = os.path.isfile(os.path.join(root, impl))
            status = "OK" if (spec_ok and impl_ok) else "DRIFT"
            if not (spec_ok and impl_ok):
                problems.append(
                    f"章节头引用缺失: spec={spec_glob}({spec_ok}) impl={impl}({impl_ok})"
                )
            print(f"  [{status}] {spec_glob}  ↔  {impl}")

    # 2) 行内文件引用存在性
    print("\n-- 文件引用（crates/.../*.rs）--")
    for f in file_refs:
        ok = os.path.isfile(os.path.join(root, f))
        status = "OK" if ok else "DRIFT"
        if not ok:
            problems.append(f"文件引用缺失: {f}")
        print(f"  [{status}] {f}")

    # 3) 实现侧符号存在性
    print("\n-- 实现侧符号（snake_case）--")
    miss = 0
    # 缩小范围：仅搜文档里出现过的 crate（去重）
    crates_seen = {crate_of(f) for f in file_refs}
    for s in symbols:
        found = False
        for c in sorted(crates_seen):
            if find_symbol(s, os.path.join(root, c)):
                found = True
                break
        if not found and find_symbol(s, os.path.join(root, "crates")):
            found = True
        status = "OK" if found else "DRIFT"
        if not found:
            miss += 1
            problems.append(f"符号引用缺失: {s}")
        print(f"  [{status}] {s}")

    print()
    if problems:
        print(f"[FAIL] 检测到 {len(problems)} 处漂移：")
        for p in problems:
            print(f"  - {p}")
        return 1
    print("[PASS] 未检测到规约↔实现漂移。")
    return 0


if __name__ == "__main__":
    sys.exit(main())
