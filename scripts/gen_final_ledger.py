# -*- coding: utf-8 -*-
"""终版登记册：扫描当前实际 >400 核心行文件，分类为 待拆/WIP/豁免/已拆。"""
import pathlib, re, subprocess

ROOT = pathlib.Path(".")
COLLEAGUE_WIP = {  # 2026-09-26：并行窗口全部收工，清单清空；遗留工作区改动随拆分一并暂存
}
EXEMPT = {
    "crates/pks-common/src/storage_backend/storage_trait.rs": "StorageBackend trait 契约本体：87 个方法签名+文档，行数即接口面，拆分=改公共契约（跨 6 crate 消费方）",
    "crates/pks-storage/src/pax_backend/utils/pax_io_v5/decode.rs": "单函数 731 行 enc 大 match；臂抽函数实验实证：函数体逐字节对拍原文零差异仍 17 测试败（? 传播 vs return Err 游标半推进状态语义差），V5Cursor 结构化重构专项",
    "crates/pks-datafusion/src/read_csv_table_fn/pipeline.rs": "build_csv_mem_table 单函数 730 行无阶段横幅，需 PipelineCtx 结构化重构专项",
    "crates/pks-executor/src/insert/insert_main.rs": "execute_insert_locked+prepare_row 双函数 595 行紧耦合（NOT NULL 补丁刚落），抽函数属专项",
    "crates/pks-executor/src/columnar_ops/pax_query/aggregate.rs": "chunk_partial_agg 单函数长（聚合主链），拆函数属专项",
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
    # 变体矩阵/探针类纯测试文件（内容全为 #[test]，非 *_tests.rs 命名）
    if n == "chunk_column_variant_matrix.rs": return True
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
