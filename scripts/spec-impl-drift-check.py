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
  3. 解析 `## N. `X.tla` ↔ `impl.rs`` 章节头 → 校验规约 .tla 与实现文件都在
  4. 解析 `[behavior-check] "<子串>" in `crates/.../file.rs`` 指令
     → 校验该行为标记子串仍存在于指定实现文件（防安全护栏被整段删除）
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

# 行为一致性护栏指令：钉死“关键安全行为标记”是否仍在实现里（见 §9）。
# 语法（行内）：[behavior-check] "<精确子串>" in `crates/.../file.rs`
# 子串按字面匹配（非正则），因此对括号/特殊字符免疫。
BEHAVIOR_RE = re.compile(
    r"\[behavior-check\]\s*\"(?P<needle>[^\"]+)\"\s+in\s+`(?P<file>crates/[^`]+\.rs)`"
)

# 弃用符号白名单：对应 crate 正被删除/重构时，文档里的历史 snake_case 符号引用
# 允许“静默消失”而不报漂移，避免误阻断 CI。需要时在此登记（注释示例见下）。
DEPRECATED_SYMBOLS = {
    # "old_sql_compat_symbol",  # pks-sql-compat 删除时登记
}


def collect_from_map(map_path: str):
    """返回 (headers, file_refs, symbols, behaviors) 四个去重集合。
    headers:   list of (spec_tla_glob, [impl_files])；impl 章节可含多个 .rs 引用。
    symbols:   set of snake_case 实现符号（word-boundary 校验用）。
    behaviors: set of (needle, file) 来自 [behavior-check] 指令（字面子串校验用）。
    """
    headers = []  # (spec_glob, [impl_file, ...])
    file_refs = set()
    symbols = set()
    behaviors = set()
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
            # [behavior-check] 行为护栏指令（占位示例含 <...> 跳过）
            for bm in BEHAVIOR_RE.findall(line):
                needle, fp = bm
                if "<" in fp or "<" in needle:
                    continue
                behaviors.add((needle, fp))
    return headers, sorted(file_refs), sorted(symbols), behaviors


def find_symbol(token: str, crate_root: str, include_tests: bool = False) -> bool:
    """在 crate 源码树里 word-boundary 命中 token 即视为存在。
    include_tests=True 时同时搜索 tests/ 目录（用于校验文档里引用的测试函数名，
    例如 D9 的多节点 Jepsen 集成测试；默认排除 tests 以免测试桩误命中生产符号）。
    """
    pat = re.compile(r"\b" + re.escape(token) + r"\b")
    for dirpath, _, files in os.walk(crate_root):
        # 跳过第三方/基准/示例目录；默认也跳过 tests（include_tests 可开启）
        skip = ("/target/", "/benches/", "/examples/")
        if not include_tests:
            skip = skip + ("/tests/",)
        if any(seg in dirpath for seg in skip):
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


def find_substring(needle: str, filepath: str) -> bool:
    """字面子串匹配（非正则），对括号/中文/特殊字符免疫。用于 behavior-check 护栏。"""
    try:
        with open(filepath, "r", encoding="utf-8", errors="ignore") as fh:
            return needle in fh.read()
    except OSError:
        return False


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

    headers, file_refs, symbols, behaviors = collect_from_map(map_path)

    problems = []
    print("=== SPEC_IMPL_MAP 漂移检测 ===")
    print(f"文档: {map_path}")
    print(f"章节: {len(headers)} | 文件引用: {len(file_refs)} | 符号: {len(symbols)} | 行为护栏: {len(behaviors)}")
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

    # 2) 行内文件引用存在性（占位示例 crates/<...> 跳过）
    print("\n-- 文件引用（crates/.../*.rs）--")
    skipped_refs = 0
    for f in file_refs:
        if "<" in f:
            skipped_refs += 1
            continue
        ok = os.path.isfile(os.path.join(root, f))
        status = "OK" if ok else "DRIFT"
        if not ok:
            problems.append(f"文件引用缺失: {f}")
        print(f"  [{status}] {f}")
    if skipped_refs:
        print(f"  [SKIP] {skipped_refs} 处占位示例（crates/<...>）已跳过")

    # 3) 实现侧符号存在性（含弃用白名单 + tests 兜底）
    print("\n-- 实现侧符号（snake_case）--")
    miss = 0
    # 缩小范围：仅搜文档里出现过的 crate（去重）
    crates_seen = {crate_of(f) for f in file_refs}
    for s in symbols:
        if s in DEPRECATED_SYMBOLS:
            print(f"  [DEPR] {s}  (弃用白名单，跳过)")
            continue
        found = False
        for c in sorted(crates_seen):
            if find_symbol(s, os.path.join(root, c)):
                found = True
                break
        # 生产源码未命中时，兜底搜索 tests/（文档引用的测试函数名，如 D9 集成测试）
        if not found and find_symbol(s, os.path.join(root, "crates"), include_tests=True):
            found = True
        if not found and find_symbol(s, os.path.join(root, "tests"), include_tests=True):
            found = True
        status = "OK" if found else "DRIFT"
        if not found:
            miss += 1
            problems.append(f"符号引用缺失: {s}")
        print(f"  [{status}] {s}")

    # 4) 行为一致性护栏（behavior-check）：字面子串是否存在于指定实现文件
    print("\n-- 行为一致性护栏（behavior-check）--")
    if not behaviors:
        print("  （文档未声明任何 [behavior-check]，跳过）")
    for needle, fp in sorted(behaviors):
        full = os.path.join(root, fp)
        ok = find_substring(needle, full)
        status = "OK" if ok else "DRIFT"
        if not ok:
            problems.append(f"行为护栏缺失: {fp} :: {needle}")
        # 只打印前 60 字符，避免长中文子串刷屏
        print(f"  [{status}] {fp} :: {needle[:60]}")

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
