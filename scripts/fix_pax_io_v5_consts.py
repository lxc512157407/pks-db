"""把 pax_io_v5 子文件里被切散的顶层 const 全部搬到 mod.rs（一次性修复脚本）。"""
import pathlib
import re

D = pathlib.Path("src/pax_backend/utils/pax_io_v5")
SRC = D / "mod.rs"

# 常量名单（来自原结构扫描，全部在子文件顶层）
NAMES = [
    "PAX_VERSION_V5", "HEADER_SIZE_V5", "BLOCK_BYTES_DEFAULT",
    "ENC_V5_FIXED", "ENC_V5_VAR", "ENC_V5_FORBP", "ENC_V5_DICT",
    "ENC_V5_FLOAT_XOR", "ENC_V5_FSST", "ENC_V5_VECTOR", "ENC_V5_LIST",
    "ENC_V5_STRUCT", "PHYS_NESTED", "NESTED_MAX_DEPTH",
    "FLAG_HAS_IVF", "FLAG_HAS_VALIDITY", "FLAG_VAR_ZSTD",
]

moved = []
for f in sorted(D.glob("*.rs")):
    if f.name == "mod.rs" or f.name.endswith("_tests.rs"):
        continue
    lines = f.read_text(encoding="utf-8").split("\n")
    keep = []
    i = 0
    while i < len(lines):
        s = lines[i].strip()
        m = re.match(r"^(?:pub(?:\(crate\))? )?const (\w+)", s)
        if m and m.group(1) in NAMES:
            # 向上收 doc/attr
            st = i
            while st > 0 and (lines[st - 1].strip().startswith("///") or lines[st - 1].strip().startswith("//") or lines[st - 1].strip().startswith("#[")):
                st -= 1
            # 向下找 ; 结束（const 可跨行）
            k = i
            while k < len(lines) and not lines[k].rstrip().endswith(";"):
                k += 1
            moved.extend(lines[st:k + 1])
            i = k + 1
            continue
        keep.append(lines[i])
        i += 1
    if len(keep) != len(lines):
        f.write_text("\n".join(keep), encoding="utf-8")
        print("stripped consts from", f.name)

# use 行统一插入各子文件（有 const 依赖才插）
use_line = "use super::{%s};\n" % ", ".join(sorted(set(
    re.search(r"const (\w+)", c).group(1) for c in moved)))
for f in sorted(D.glob("*.rs")):
    if f.name == "mod.rs" or f.name.endswith("_tests.rs"):
        continue
    t = f.read_text(encoding="utf-8")
    if "use super::{BLOCK_BYTES_DEFAULT" in t or "use super::{" not in use_line:
        pass
    needs = [n for n in NAMES if re.search(r"\b" + n + r"\b", t)]
    if not needs:
        continue
    if re.search(r"^use super::\{", t, re.M):
        # 已有 use super::{...}：把缺的名字并进去
        m = re.search(r"^use super::\{([^}]*)\};", t, re.M)
        have = {x.strip() for x in m.group(1).split(",")}
        merged = sorted(have | set(needs))
        t = t.replace(m.group(0), "use super::{%s};" % ", ".join(merged), 1)
    else:
        lines = t.split("\n")
        pos = 0
        for i, l in enumerate(lines):
            if l.startswith("use "):
                pos = i + 1
        lines.insert(pos, "use super::{%s};" % ", ".join(sorted(needs)))
        t = "\n".join(lines)
    f.write_text(t, encoding="utf-8")
    print("use added to", f.name)

# mod.rs：确保 moved 的 const 都在（去重）
t = SRC.read_text(encoding="utf-8")
block = "\n".join(moved)
if "const PAX_VERSION_V5" not in t:
    t = t.replace("mod codec;", block + "\n\nmod codec;")
    SRC.write_text(t, encoding="utf-8")
    print("consts written to mod.rs")
else:
    print("mod.rs already has consts; skip (check manually)")
