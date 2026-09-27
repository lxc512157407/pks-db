"""pax_io_v5.rs（4024 行）目录化拆分：header+frame / encode / decode / lanes+stats / codec。

行边界来自结构扫描（2026-09-26）；分组保持原文 1:1，不改任何函数体。
"""
import pathlib
import re

SRC = pathlib.Path("src/pax_backend/utils/pax_io_v5.rs")
OUT = pathlib.Path("src/pax_backend/utils/pax_io_v5")

lines = SRC.read_text(encoding="utf-8").split("\n")
N = len(lines)


def sig_line(name):
    return next(i for i, l in enumerate(lines) if re.search(r"(?:fn|struct|enum|impl|const|static|type) " + name + r"[\(<: =]", l))


def doc_start(idx):
    j = idx
    while j > 0 and (lines[j - 1].strip().startswith("///") or lines[j - 1].strip().startswith("//") or lines[j - 1].strip().startswith("#[")):
        j -= 1
    return j


def mod_line(name):
    return next(i for i, l in enumerate(lines) if re.search(r"mod " + name + r" \{", l))


# 常量区（33-77）+ PaxHeaderV5 结构 + header 读写 → header.rs
hdr_struct = doc_start(sig_line("PaxHeaderV5"))
write_hdr = doc_start(sig_line("write_header_v5"))
# frame 写读
write_block = doc_start(sig_line("write_pax_block_v5"))
# BitWriter + float xor
bitw = doc_start(sig_line("BitWriter"))
# V5Lane + 统计区
lane = doc_start(sig_line("V5Lane"))
# build_v5_frame 编码组
build = doc_start(sig_line("build_v5_frame"))
# skip/read 解码组
skip_c = doc_start(sig_line("skip_column_block_v5"))
read_c = doc_start(sig_line("read_column_block_v5_from_slice"))
# take_validity 解码辅助
take_v = doc_start(sig_line("take_validity"))
# 第一个测试块
cross_t = doc_start(mod_line("v5_crosscheck_tests"))
# BitReaderV5 + codec 组（测试块之后）
bitr = doc_start(sig_line("BitReaderV5"))
# float_xor_tests 块
fx_t = doc_start(mod_line("float_xor_tests"))

head_use = lines[:32]  # doc 头 + use 区（1-32）

OUT.mkdir(exist_ok=True)


def rng(a, b):
    return "\n".join(lines[a:b]).rstrip()


# header.rs：常量 + PaxHeaderV5 + header 读写 + frame 外壳
(OUT / "header.rs").write_text(
    "//! PAX v5 头与帧常量（自 pax_io_v5.rs 1:1 下沉）。\n\n"
    + "\n".join(head_use).rstrip() + "\n\n"
    + rng(hdr_struct, bitw) + "\n", encoding="utf-8")

# xor.rs：BitWriter + float xor + phys/codec 数值辅助
(OUT / "xor.rs").write_text(
    "//! float-xor 位级编解码与 BitWriter（自 pax_io_v5.rs 1:1 下沉）。\n\n"
    + "\n".join(head_use).rstrip() + "\n\n"
    + rng(bitw, lane) + "\n", encoding="utf-8")

# lanes.rs：V5Lane + 全部统计面
(OUT / "lanes.rs").write_text(
    "//! v5 编码 lane 统计与观测面（自 pax_io_v5.rs 1:1 下沉）。\n\n"
    + "\n".join(head_use).rstrip() + "\n\n"
    + rng(lane, build) + "\n", encoding="utf-8")

# encode.rs：build_v5_frame 编码组（dict/varint/zonemap/16b）
(OUT / "encode.rs").write_text(
    "//! v5 列帧编码组（自 pax_io_v5.rs 1:1 下沉）：build_v5_frame + dict/zonemap/16b 辅助。\n\n"
    + "\n".join(head_use).rstrip() + "\n\n"
    + rng(build, skip_c) + "\n", encoding="utf-8")

# decode.rs：skip/read + take_validity/phys_width/forbp
(OUT / "decode.rs").write_text(
    "//! v5 列帧解码组（自 pax_io_v5.rs 1:1 下沉）：read/skip + validity + forbp 反打包。\n\n"
    + "\n".join(head_use).rstrip() + "\n\n"
    + rng(skip_c, cross_t) + "\n", encoding="utf-8")

# codec.rs：BitReaderV5 + fsst/vector/list/struct/varint codec（crosscheck 测试块之后到 float_xor_tests 前）
(OUT / "codec.rs").write_text(
    "//! v5 专用 codec（自 pax_io_v5.rs 1:1 下沉）：BitReaderV5 + fsst/vector/list/struct/varint。\n\n"
    + "\n".join(head_use).rstrip() + "\n\n"
    + rng(bitr, fx_t) + "\n", encoding="utf-8")

# 测试外置（6 个内联块 → 独立文件，cfg(test) 壳保留在块内）
for m in ("v5_crosscheck_tests", "float_xor_tests", "fsst_tests", "vector_frame_tests", "nested_frame_tests", "type_enc_matrix_tests", "v5_idx_crosscheck_tests"):
    st = mod_line(m)
    depth = 0
    k = st
    while k < N:
        depth += lines[k].count("{") - lines[k].count("}")
        if depth == 0:
            break
        k += 1
    body = "\n".join(lines[st:k + 1]).rstrip()
    (OUT / (m + ".rs")).write_text(
        "//! " + m + "（自 pax_io_v5.rs 内联块外置，内容 1:1）。\n\n#[cfg(test)]\n" + body + "\n",
        encoding="utf-8")

# mod.rs
decls = []
for name in ("header", "xor", "lanes", "encode", "decode", "codec"):
    decls.append(f"mod {name};\npub(crate) use {name}::*;")
for m in ("v5_crosscheck_tests", "float_xor_tests", "fsst_tests", "vector_frame_tests", "nested_frame_tests", "type_enc_matrix_tests", "v5_idx_crosscheck_tests"):
    decls.append(f"#[cfg(test)]\nmod {m};")

(OUT / "mod.rs").write_text(
    "//! PAX v5 编解码（pax_io_v5.rs 目录化 1:1 下沉）。\n\n"
    + "\n".join(head_use).rstrip() + "\n\n"
    + "\n".join(decls) + "\n", encoding="utf-8")

SRC.unlink()
print("pax_io_v5/ written:", sorted(p.name for p in OUT.glob("*.rs")))
