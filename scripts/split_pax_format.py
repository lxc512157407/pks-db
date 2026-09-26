# -*- coding: utf-8 -*-
"""pks-format/pax.rs (1022) → pax/ 目录（头/块/帧+解码族）。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-format\src\pax.rs")
OUT = SRC.parent / "pax"
lines = SRC.read_text(encoding="utf-8").split("\n")


def strip_literals(line):
    out = []
    i = 0
    n = len(line)
    while i < n:
        c = line[i]
        if c == '"':
            out.append('"')
            i += 1
            while i < n:
                if line[i] == "\\" and i + 1 < n:
                    i += 2
                    continue
                if line[i] == '"':
                    out.append('"')
                    i += 1
                    break
                i += 1
            continue
        if c == "'":
            if i + 1 < n and (line[i + 1].isalpha() or line[i + 1] == "_"):
                out.append(c)
                i += 1
                continue
            out.append("'")
            i += 1
            while i < n:
                if line[i] == "\\" and i + 1 < n:
                    i += 2
                    continue
                if line[i] == "'":
                    out.append("'")
                    i += 1
                    break
                i += 1
            continue
        out.append(c)
        i += 1
    return "".join(out)


def balance(line):
    s = strip_literals(line)
    st = s.strip()
    if st.startswith("//"):
        return 0
    return s.count("{") - s.count("}")


def doc_start(pat_str, from_=0):
    pat = re.compile(pat_str)
    idx = next(i for i, l in enumerate(lines) if i >= from_ and pat.match(l))
    s = idx
    while s > 0:
        prev = lines[s - 1].strip()
        if prev.startswith("///") or prev.startswith("#[") or prev.startswith("//"):
            s -= 1
        else:
            break
    return s


def _span_of(anchor):
    s = doc_start(r"^    (pub(\(\w+\))?\s+)?fn\s+%s\b" % re.escape(anchor))
    depth = 0
    started = False
    e = s
    while e < len(lines):
        b = balance(lines[e])
        depth += b
        if b != 0:
            started = True
        if started and depth <= 0:
            break
        e += 1
    return s, e


def seg(a, b):
    return "\n".join(lines[a:b])


B_HEADER = doc_start(r"^pub struct FileHeader")
B_BLOCK = doc_start(r"^pub struct Block")
B_FRAME = doc_start(r"^pub struct ColumnFrame")
B_DECFIX = doc_start(r"^    fn decode_fixed")
B_DECVAR = doc_start(r"^    fn decode_var")
B_DECFORB = doc_start(r"^    fn decode_forbp")
B_DICT = doc_start(r"^    fn decode_dict")
B_FXOR = doc_start(r"^    fn decode_float_xor")
B_FSST = doc_start(r"^    fn decode_fsst")
B_VEC = doc_start(r"^    fn decode_vector")
B_NEST = doc_start(r"^    fn decode_nested")
# impl 闭（从 impl ColumnFrame 起）
impl_start = doc_start(r"^impl ColumnFrame")
d = 0
started = False
k = impl_start
while k < len(lines):
    b = balance(lines[k])
    d += b
    if b != 0:
        started = True
    if started and d <= 0:
        break
    k += 1
impl_end = k
print("bounds: header=%d block=%d frame=%d impl=%d..%d" % (B_HEADER, B_BLOCK, B_FRAME, impl_start, impl_end))

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"

DECL = """
// ===== 模块拆分（2026-09-26，自原 1022 行单文件按层拆出）=====
// 文件头：FileHeader + check_pairing + phys_width
mod header;
// 块：Block（内存视图）
mod block;
// 列帧结构：ColumnFrame/DecodedColumn/Ivf/ListValue/StructValue + parse 入口
mod frame;
// 解码族：fixed/var/forbp
mod decode_basic;
// 解码族：dict/float_xor/fsst
mod decode_compact;
// 解码族：vector/nested
mod decode_complex;

pub use block::*;
pub use frame::*;
pub use header::*;
pub(crate) use decode_basic::*;
pub(crate) use decode_compact::*;
pub(crate) use decode_complex::*;
"""

(OUT / "mod.rs").write_text(seg(0, B_HEADER) + DECL, encoding="utf-8")
(OUT / "header.rs").write_text(HDR + seg(B_HEADER, B_BLOCK) + "\n", encoding="utf-8")
(OUT / "block.rs").write_text(HDR + seg(B_BLOCK, B_FRAME) + "\n", encoding="utf-8")

# frame.rs = 帧结构 + impl 头（parse/parse_at）
(OUT / "frame.rs").write_text(HDR + seg(B_FRAME, B_DECFIX) + "\n}\n", encoding="utf-8")
# decode_basic = decode_fixed/var/forbp
def group_body(names):
    spans = sorted(_span_of(a) for a in names)
    return "\n\n".join(seg(s, e + 1) for s, e in spans)

basic = re.sub(r"^    fn ", r"    pub(crate) fn ", group_body(["decode_fixed", "decode_var", "decode_forbp"]), flags=re.M)
(OUT / "decode_basic.rs").write_text(HDR + "impl ColumnFrame {\n" + basic + "\n}\n", encoding="utf-8")
compact = re.sub(r"^    fn ", r"    pub(crate) fn ", group_body(["decode_dict", "decode_float_xor", "decode_fsst"]), flags=re.M)
(OUT / "decode_compact.rs").write_text(HDR + "impl ColumnFrame {\n" + compact + "\n}\n", encoding="utf-8")
complex_ = re.sub(r"^    fn ", r"    pub(crate) fn ", group_body(["decode_vector", "decode_nested"]), flags=re.M)
(OUT / "decode_complex.rs").write_text(HDR + "impl ColumnFrame {\n" + complex_ + "\n}\n", encoding="utf-8")

for f in OUT.iterdir():
    txt = f.read_text(encoding="utf-8")
    bal = 0
    for ln in txt.split("\n"):
        if ln.strip():
            bal += balance(ln)
    print("%5d  %s balance=%d" % (txt.count("\n"), f.name, bal))
