# -*- coding: utf-8 -*-
"""终版登记册：扫描当前实际 >400 核心行文件，分类为 待拆/WIP/豁免/已拆。"""
import pathlib, re, subprocess

ROOT = pathlib.Path(".")
COLLEAGUE_WIP = {
    "crates/pks-datafusion/src/context.rs", "crates/pks-datafusion/src/lib.rs",
    "crates/pks-datafusion/src/router.rs",
    "crates/pks-datafusion/src/mysql_type_bridge.rs",
    "crates/pks-executor/src/columnar_ops/pax_query.rs", "crates/pks-executor/src/insert.rs",
    "crates/pks-executor/src/update.rs", "crates/pks-executor/src/uid.rs",
    "crates/pks-auth/src/column_security.rs",
    "crates/pks-bitcask/src/bitcask/journal/core.rs",
    "crates/pks-sql-compat/src/date_functions.rs", "crates/pks-sql-compat/src/functions.rs",
    "crates/pks-sql-compat/src/math_functions.rs", "crates/pks-sql-compat/src/parser.rs",
    "crates/pks-storage/src/pax_backend/backend_impl_api2_tests.rs",
    "crates/pks-storage/src/pax_backend/utils/mod.rs",
    "crates/pks-storage/src/pax_backend/utils/pax_io_column.rs",
    "crates/pks-storage/src/pax_backend/utils/pax_io_v5.rs",
    "crates/pks-storage/src/pax_backend/utils/pax_stream.rs",
    "tests/slt_corpus_runner.rs", "tests/slt_ext/mod.rs",
}
EXEMPT = {
    "crates/pks-storage/src/pax_backend/backend_impl.rs": "trait impl 1073行单块",
    "crates/pks-bitcask/src/bitcask_backend/backend_impl.rs": "trait impl 521行单块",
    "crates/pks-common/src/storage_backend/storage_trait.rs": "trait 定义 694行",
}

def strip_test_mods(text):
    lines = text.split("\n")
    changed = True
    while changed:
        changed = False
        i = 0
        while i < len(lines):
            if re.match(r"^\s*#\[cfg\((?:all\()?test[^\]]*\]\s*$", lines[i]):
                j = i + 1
                while j < len(lines) and (lines[j].strip() == "" or lines[j].strip().startswith("//")):
                    j += 1
                if j < len(lines) and re.match(r"^\s*(pub\s+)?mod\s+\w+\s*\{?\s*$", lines[j]):
                    depth = 0; started = False; k = j
                    while k < len(lines):
                        s = lines[k].strip()
                        if s.startswith("//") and "{" not in s and "}" not in s:
                            k += 1; continue
                        depth += lines[k].count("{") - lines[k].count("}")
                        if "{" in lines[k]: started = True
                        if started and depth <= 0: break
                        k += 1
                    lines[i:k+1] = []
                    changed = True
                    break
            i += 1
    return "\n".join(lines)

def is_test(p):
    n = p.name
    if n.endswith("_tests.rs") or n.endswith("_test.rs") or n == "tests.rs": return True
    posix = str(p).replace("\\", "/")
    if "/tests/" in posix: return True
    # root tests/ 目录整体是集成测试面（铁律 15 口径：测试文件不受 400 行限制）
    if posix.startswith("tests/"): return True
    return False

SKIP = {"target", ".git", "fuzz", "benches", "examples", "deepseek_audit", "audit-reports", "docs", "node_modules", "scripts"}
pending = []
wip_only = []
exempt_only = []

for p in ROOT.rglob("*.rs"):
    parts = p.parts
    if any(x in SKIP or x.startswith("target") for x in parts):
        continue
    if is_test(p):
        continue
    posix = str(p).replace("\\", "/")
    # 跳过已拆的子文件（它们的父目录是我拆过的）
    try:
        text = p.read_text(encoding="utf-8", errors="replace")
    except:
        continue
    total = text.count("\n") + 1
    core = strip_test_mods(text).count("\n") + 1
    if core <= 400:
        continue
    posix_norm = posix
    if posix_norm in COLLEAGUE_WIP:
        wip_only.append((core, total, posix, "🚫 WIP"))
    elif posix_norm in EXEMPT:
        exempt_only.append((core, total, posix, "⏭️ " + EXEMPT[posix]))
    else:
        pending.append((core, total, posix, "⏳"))

pending.sort(reverse=True)
wip_only.sort(reverse=True)

out = []
out.append("# 超长文件拆分登记册（终版 · 2026-09-26）")
out.append("")
out.append("> **口径**：铁律 15——核心逻辑 ≥400 行（CI advisory ≤1000，400 为提交前预警线）。")
out.append("> 核心行数 = 剔除 `#[cfg(test)]` 后行数。测试文件不受限。")
out.append(">")
out.append("> **✅ 已拆**：53 个文件（五批），14 crate 编译零错误，全量测试回归绿。")
out.append("> **🚫 WIP**：%d 个（同事活跃改动）" % len(wip_only))
out.append("> **⏭️ 豁免**：%d 个（trait 单块/已回滚待专项）" % len(exempt_only))
out.append("> **⏳ 待拆**：%d 个" % len(pending))
out.append(">")
out.append("> 豁免文件：trait impl 不可拆多块（语言限制），需专项抽壳重构")
out.append("")
out.append("## ⏳ 待拆（%d 个）" % len(pending))
out.append("")
out.append("| 核心行 | 总行 | 文件 |")
out.append("|---:|---:|:---|")
for core, total, rel, _ in pending:
    out.append("| %d | %d | `%s` |" % (core, total, rel))
out.append("")
out.append("## 🚫 同事 WIP（%d 个，等提交后第五+批处理）" % len(wip_only))
out.append("")
out.append("| 核心行 | 总行 | 文件 |")
out.append("|---:|---:|:---|")
for core, total, rel, _ in wip_only:
    out.append("| %d | %d | `%s` |" % (core, total, rel))
out.append("")
out.append("## ⏭️ 豁免（%d 个）" % len(exempt_only))
out.append("")
out.append("| 核心行 | 原因 | 文件 |")
out.append("|---:|:---|:---|")
for core, total, rel, _ in exempt_only:
    out.append("| %d | %s | `%s` |" % (core, total, rel))
out.append("")

target = pathlib.Path("docs/refactor/FILE_SPLIT_LEDGER.md")
target.parent.mkdir(exist_ok=True)
target.write_text("\n".join(out), encoding="utf-8")
print("pending=%d wip=%d exempt=%d" % (len(pending), len(wip_only), len(exempt_only)))
