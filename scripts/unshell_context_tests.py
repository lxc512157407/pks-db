"""context/ 测试文件剥壳（声明 mod X; + 文件内 mod X { 双层嵌套修复）。"""
import pathlib
import re

D = pathlib.Path("src/context")

for f in sorted(D.glob("*_tests.rs")):
    t = f.read_text(encoding="utf-8")
    m = re.search(r"^mod (\w+) \{", t, re.M)
    if not m or f.stem != m.group(1):
        continue
    lines = t.split("\n")
    mi = next(i for i, l in enumerate(lines) if re.match(r"mod " + f.stem + r" \{", l))
    # 配对闭：从 mi 起 depth 配对（不取最后一个顶格 }，防误判）
    depth = 0
    close = None
    for k in range(mi, len(lines)):
        depth += lines[k].count("{") - lines[k].count("}")
        if depth == 0 and k > mi:
            close = k
            break
    if close is None:
        print("SKIP (no close):", f.name)
        continue
    body = lines[mi + 1:close]
    out = [l[4:] if l.startswith("    ") else l for l in body]
    # cfg 行保留（mod 壳前最近一条）
    cfg = "#[cfg(test)]"
    for k in range(mi - 1, max(mi - 5, -1), -1):
        if lines[k].strip().startswith("#[cfg("):
            cfg = lines[k].strip()
            break
    header = "\n".join(l for l in lines[:mi] if not l.strip().startswith("#[cfg")).rstrip()
    f.write_text(header + "\n\n" + cfg + "\n" + "\n".join(out).rstrip() + "\n", encoding="utf-8")
    print("unshelled", f.name)
