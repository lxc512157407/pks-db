#!/usr/bin/env python3
"""Regenerate the 10pct subset corpus from target/mtr_density_mysql.json."""
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from mysql_mtr_to_slt import convert_file

ROOT = Path(__file__).parent.parent
SUBSET_JSON = ROOT / "target" / "mtr_density_mysql.json"
DST = ROOT / "corpus" / "mysql-mtr-10pct"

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
    out = DST / (f.stem + ".slt")
    out.write_text(slt, encoding="utf-8")
    ok += 1
    total += slt.count("statement ")
    print(f"[ok] {f.relative_to(root)} → {out.name} ({slt.count('statement ')} stmts)")

print(f"[regen] 完成 {ok} 文件 / {total} 语句 → {DST}")
