# -*- coding: utf-8 -*-
"""生成超长文件拆分清单（铁律 15：核心逻辑 400 行硬限 / 数据结构 600 行）。

核心行数 = 剔除 #[cfg(test)] mod 块后的行数（测试不计入判定基数）。
排除：tests/ 目录、*_tests.rs、benches/、examples/、fuzz/、审计快照、构建产物。
"""
import pathlib, re, subprocess, json

ROOT = pathlib.Path(r"F:\datachain\pks-db")
SKIP_DIRS = {"target", ".git", "fuzz", "benches", "examples", "deepseek_audit",
             "audit-reports", "node_modules", "docs"}
files = []
for p in ROOT.rglob("*.rs"):
    parts = p.parts
    skip = False
    for part in parts:
        if part in SKIP_DIRS or part.startswith("target"):
            skip = True
            break
    if skip:
        continue
    if p.name.endswith("_tests.rs") or p.name.endswith("_probe.rs") or p.name == "tests.rs":
        continue
    if "/tests/" in str(p).replace("\\", "/") or "\\tests\\" in str(p):
        continue
    files.append(p)

def strip_test_mods(text):
    """剔除 #[cfg(test)] mod X { ... }（花括号配对）后的文本与行数。"""
    out = []
    i = 0
    lines = text.split("\n")
    n = len(lines)
    depth_skip = 0
    for i, line in enumerate(lines):
        if depth_skip > 0:
            depth_skip += line.count("{") - line.count("}")
            continue
        m = re.match(r"^\s*#\[cfg\(all?\(test[^\)]*\)\)\]\s*$", line)
        if m:
            # 找下一个非空非注释行，若是 mod 声明则开始剥离
            j = i + 1
            while j < n and (lines[j].strip() == "" or lines[j].strip().startswith("//")):
                j += 1
            if j < n and re.match(r"^\s*(pub\s+)?mod\s+\w+\s*\{?\s*$", lines[j]):
                # 从 i 开始跳到 mod 块结束
                depth = 0
                started = False
                k = j
                while k < n:
                    depth += lines[k].count("{") - lines[k].count("}")
                    if "{" in lines[k]:
                        started = True
                    if started and depth <= 0:
                        break
                    k += 1
                depth_skip = 1  # 从 i+1 到 k 由下方通用计数跳过？不——直接跳过区间
                # 直接跳过 i..k：把 out 不追加，调整循环
                # 简化实现：标记跳过行区间
                for _ in range(i, k + 1):
                    pass
                lines[i:k + 1] = []
                return strip_test_mods("\n".join(lines))
        out.append(line)
    return "\n".join(out)

results = []
for p in files:
    try:
        text = p.read_text(encoding="utf-8", errors="replace")
    except Exception:
        continue
    total = text.count("\n") + 1
    core_text = strip_test_mods(text)
    core = core_text.count("\n") + 1
    if core > 400:
        results.append((core, total, str(p.relative_to(ROOT))))

results.sort(reverse=True)

# WIP 文件（git status 脏）
# 会话开始时（2026-09-26 夜）的同事 WIP 快照——git status 当时脏的源码文件。
# 动态原则：这批文件等同事提交后解除；拆分者自己的改动不算 WIP。
wip = set(x.replace("\\", "/") for x in [
    "crates/pks-datafusion/src/context.rs",
    "crates/pks-datafusion/src/lib.rs",
    "crates/pks-datafusion/src/router.rs",
    "crates/pks-executor/src/columnar_ops/pax_query.rs",
    "crates/pks-executor/src/insert.rs",
    "crates/pks-sql-compat/src/date_functions.rs",
    "crates/pks-sql-compat/src/functions.rs",
    "crates/pks-sql-compat/src/math_functions.rs",
    "crates/pks-sql-compat/src/parser.rs",
    "crates/pks-storage/src/pax_backend/backend_impl_api2_tests.rs",
    "crates/pks-storage/src/pax_backend/utils/mod.rs",
    "crates/pks-storage/src/pax_backend/utils/pax_io_column.rs",
    "crates/pks-storage/src/pax_backend/utils/pax_io_v5.rs",
    "crates/pks-storage/src/pax_backend/utils/pax_stream.rs",
    "tests/slt_corpus_runner.rs",
    "tests/slt_ext/mod.rs",
])

report = ["# 超长文件拆分登记册（铁律 15：核心逻辑 ≥400 行）",
          "",
          "> 生成时间：2026-09-26 深夜批。核心行数 = 剔除 `#[cfg(test)]` mod 后行数。",
          "> 状态：⏳ 待拆 / ✅ 已拆 / 🚫 WIP（同事在动，跳过）/ ⏭️ 跳过（无法确定）",
          "",
          "| 核心行 | 总行 | 状态 | 文件 |",
          "|---:|---:|:---|:---|"]
for core, total, rel in results:
    mark = "🚫 WIP" if rel.replace("\\", "/") in wip else "⏳"
    report.append("| %d | %d | %s | `%s` |" % (core, total, mark, rel))

out = ROOT / "docs" / "refactor" / "FILE_SPLIT_LEDGER.md"
out.parent.mkdir(exist_ok=True)
out.write_text("\n".join(report), encoding="utf-8")
print("total >400 core files:", len(results))
print("wip:", sum(1 for _, _, r in results if r.replace("\\", "/") in wip))
print("ledger:", out)
print("--- top 30 ---")
for core, total, rel in results[:30]:
    w = " WIP!" if rel.replace("\\", "/") in wip else ""
    print("%5d/%5d %s%s" % (core, total, rel, w))
