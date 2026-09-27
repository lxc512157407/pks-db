"""decode.rs 臂下沉变换：长臂（DICT/VAR/FSST/VECTOR/STRUCT）抽成 decode_*_frame 函数。

方案（最小侵入）：
- 臂内只读共享量（data/phys/has_validity/data_count/frame_end）+ 可变游标 pos。
- 抽出的函数签名统一：fn decode_X_frame(data: &[u8], pos: &mut usize, phys: u8,
  has_validity: bool, data_count: usize, frame_end: usize) -> io::Result<(TypedColumn, Vec<bool>, Option<ZoneMap>)>
- 臂内 return Err(...) 语义在函数体中等价（?/return Err 直接对齐）。
- match 臂替换为一行调用。
共享量以参数传入；臂内定义的局部变量全部留在函数体内，零语义变化。
"""
import pathlib
import re

P = pathlib.Path("src/pax_backend/utils/pax_io_v5/decode.rs")
raw = P.read_text(encoding="utf-8").replace("\r\n", "\n")
lines = raw.split("\n")
N = len(lines)

STR_RE = re.compile(r'"(?:[^"\\]|\\.)*"')


def sl(line):
    return STR_RE.sub('""', line)


def find(sub, from_=0):
    return next(i for i in range(from_, N) if sub in lines[i])


def arm_close(open_line):
    """臂开 { 行 → 配对闭 } 行（臂闭 } 行）。"""
    depth = 0
    for k in range(open_line, N):
        s = sl(lines[k])
        depth += s.count("{") - s.count("}")
        if depth == 0 and "{" in "".join(sl(x) for x in lines[open_line:k + 1]):
            return k
    raise SystemExit("arm no close")


fn_line = find("pub fn read_column_block_v5_from_slice")

# 臂抽取清单：tag -> (函数名)
LONG = {
    "ENC_V5_DICT": "decode_dict_frame",
    "ENC_V5_VAR": "decode_var_frame",
    "ENC_V5_FSST": "decode_fsst_frame",
    "ENC_V5_VECTOR": "decode_vector_frame",
    "ENC_V5_STRUCT": "decode_struct_frame",
}

HEADER = ("fn {fname}(data: &[u8], pos: &mut usize, phys: u8, has_validity: bool,\n"
          "    data_count: usize, frame_end: usize,\n"
          ") -> io::Result<(crate::columnar_store::types::TypedColumn, Vec<bool>, Option<crate::zone_map::ZoneMap>)> {{")

extracted = []  # (函数全文)
replace_ops = []  # (start, end, 替换行们)

for tag, fname in LONG.items():
    open_line = next(i for i in range(fn_line, N) if lines[i].strip() == tag + " => {")
    close = arm_close(open_line)
    body = lines[open_line + 1:close]  # 臂体（不含 tag 行与闭 }）
    # 去一层缩进（臂体比函数体多 4 空格）
    ded = [l[4:] if l.startswith("    ") else l for l in body]
    fn_text = HEADER.format(fname=fname) + "\n" + "\n".join(ded).rstrip() + "\n}"
    extracted.append(fn_text)
    call = (f"            {tag} => {fname}(data, &mut pos, phys, has_validity, data_count, frame_end)?,")
    # 原臂是 expression 值（产 tuple）——函数返回 Result，用 ? 展开
    replace_ops.append((open_line, close, [call]))

# 自底向上替换（保行号有效）
for start, end, rep in sorted(replace_ops, key=lambda x: -x[0]):
    lines[start:end + 1] = rep

# 抽出函数追加到文件尾
out = "\n".join(lines).rstrip() + "\n\n" + "\n\n".join(extracted) + "\n"
P.write_text(out, encoding="utf-8")
print("arms extracted:", list(LONG.values()), "| new total lines:", len(out.split("\n")))
