#!/usr/bin/env python3
"""Regenerate the tidb-mtr 10pct subset corpus from target/mtr_density_tidb.json.

镜像 regen_10pct.py（mysql 线）：tidb 密度门子集用当前 mysql_mtr_to_slt.py
（含 BATCH-11~41 全部转换器改进）重新转换，对照旧基线 slt-ledger-mtr-tidb-v2。
"""
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from mysql_mtr_to_slt import convert_file

ROOT = Path(__file__).parent.parent
SUBSET_JSON = ROOT / "target" / "mtr_density_tidb.json"
DST = ROOT / "corpus" / "tidb-mtr-10pct"

with open(SUBSET_JSON, encoding="utf-8") as f:
    meta = json.load(f)

root = Path(meta["root"])
files = [root / r["file"] for r in meta["subset"]]
print(f"[regen] 子集 {len(files)} 文件（密度 ≤10%）")

DST.mkdir(parents=True, exist_ok=True)
ok = 0
total = 0
for f in files:
    slt = convert_file(f)
    if slt is None:
        print(f"[skip] {f.relative_to(root)}")
        continue
    # 输出保留相对子目录：tidb t/ 有子目录结构，平铺 f.stem 会同名互覆
    # （184 源 → 160 盘上文件，24 个丢失——BATCH-43 实锤修复）
    rel = f.relative_to(root)
    out = DST / rel.with_suffix(".slt")
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(slt, encoding="utf-8")
    ok += 1
    total += slt.count("statement ")
    print(f"[ok] {rel} → {out.name} ({slt.count('statement ')} stmts)")

print(f"[regen] 完成 {ok} 文件 / {total} 语句 → {DST}")
