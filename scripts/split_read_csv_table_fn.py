# -*- coding: utf-8 -*-
"""把 read_csv_table_fn.rs (4505 行) 按层拆分为目录模块。

切片区间为 1-based 闭区间，内容逐字保真；测试模块剥掉 `#[cfg]`/`mod X {}`
包装并整体去 4 空格缩进（已核实文件无 r#" 原始字符串，dedent 安全）。
"""
import pathlib, re, sys

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-datafusion\src\read_csv_table_fn.rs")
OUT = SRC.parent / "read_csv_table_fn"
lines = SRC.read_text(encoding="utf-8").splitlines(keepends=True)

def seg(a, b):
    assert 1 <= a <= b <= len(lines), (a, b, len(lines))
    return "".join(lines[a - 1 : b])

def strip_mod(name, text):
    """剥掉模块包装：`/// doc`（保留）`#[cfg]`（丢弃，移到声明处）`mod X {`（丢弃）`}`（丢弃），其余 dedent 4。"""
    ls = text.splitlines(keepends=True)
    idx = next(i for i, l in enumerate(ls) if l.startswith("mod %s {" % name))
    start = idx
    while start > 0 and ls[start - 1].startswith("#["):
        start -= 1
    # 尾部：从后往前跳过空行，找到模块闭合 `}`
    end = len(ls) - 1
    while end > idx and ls[end].strip() == "":
        end -= 1
    assert ls[end].rstrip("\r\n") == "}", (name, repr(ls[end]))
    out = []
    for l in ls[idx + 1 : end]:
        # 行首每 4 空格剥一层（模块体统一 -4 缩进）；CRLF 归一为 LF
        l = l.rstrip("\r\n") + "\n"
        stripped = l.lstrip(" ")
        indent = len(l) - len(stripped)
        out.append(" " * max(indent - 4, 0) + stripped)
    return "".join(out)

def pub_super(text):
    """顶层非 pub 项统一 pub(super)（模块内部 API，可见性封在 read_csv_table_fn 子树内）。"""
    return re.sub(r"^(fn|struct|enum|const|static|type) ", r"pub(super) \1 ", text, flags=re.M)

OUT.mkdir(exist_ok=True)

HDR_LEX = """//! read_csv 词法/归一化层（自 read_csv_table_fn.rs 拆出，2026-09-26）：
//! 引号感知切分/计数、逻辑行、引号内换行折叠、多字节分隔符哨兵、主流行
//! 剥离、引号可信度检测、glob 展开、文件读取（gzip 解压）与小数分隔符重写。

use datafusion::common::Result;
"""

HDR_PIPELINE = """//! read_csv 构建管线（自 read_csv_table_fn.rs 拆出，2026-09-26）：
//! build_csv_mem_table 主编排——delimiter/header/quote 判定 → schema 推断与
//! 列名补全 → 逐文件解析 → 列序对齐/union_by_name → 类型提升 → 保序 MemTable。

use datafusion::common::{plan_err, Result};
use datafusion::datasource::TableProvider;
use std::sync::Arc;
"""

HDR_PROMOTE = """//! read_csv 类型推断与提升（自 read_csv_table_fn.rs 拆出，2026-09-26）：
//! decimal/temporal/自定义格式列的采样检测（detect_*）、schema 提升
//! （apply_*）与批次值级重建（promote_*），对拍 DuckDB CSV sniffer。

use datafusion::common::Result;
use std::sync::Arc;
"""

HDR_SNIFF = """//! read_csv 嗅探与列名规范（自 read_csv_table_fn.rs 拆出，2026-09-26）：
//! header/delimiter 嗅探、normalize_names 规范化、header completion。
"""

MOD_TAIL = """
// ===== 模块拆分（2026-09-26，自原 4505 行单文件按层拆出；测试模块原名单独成文件）=====
// 词法/归一化层：引号感知切分/计数、逻辑行、换行折叠、多字节分隔符哨兵、
// 主流行剥离、引号可信度、glob 展开、文件读取（gzip）
mod lex;
// 构建管线：build_csv_mem_table 主编排
mod pipeline;
// 类型推断与提升：detect_* 采样检测 / apply_* schema 提升 / promote_* 批次重建
mod promote;
// 嗅探与列名规范：header/delimiter 嗅探、normalize_names、header completion
mod sniff;

pub use promote::parse_time_str_to_us;
use lex::*;
use pipeline::build_csv_mem_table;
use promote::*;
use sniff::*;

#[cfg(test)]
mod read_csv_fn_tests;
#[cfg(test)]
mod multi_file_order_tests;
#[cfg(all(test, feature = "sql-compat"))]
mod multibyte_delim_abac_probe;
#[cfg(all(test, feature = "sql-compat"))]
mod many_bytes_probe;
#[cfg(test)]
mod readahead_order_probe;
#[cfg(test)]
mod sniffer_pure_tests;
#[cfg(test)]
mod read_csv_exec_r15f_tests;
"""

# ---- 主逻辑文件 ----
(OUT / "lex.rs").write_text(
    HDR_LEX + pub_super(seg(1153, 1270)) + "\n" + pub_super(seg(1381, 1569)) + "\n" + pub_super(seg(2399, 2508)),
    encoding="utf-8",
)
(OUT / "pipeline.rs").write_text(
    HDR_PIPELINE + pub_super(seg(420, 1151)), encoding="utf-8"
)
(OUT / "promote.rs").write_text(
    HDR_PROMOTE + pub_super(seg(1571, 2397)), encoding="utf-8"
)
(OUT / "sniff.rs").write_text(
    HDR_SNIFF + pub_super(seg(1272, 1379)) + "\n" + pub_super(seg(2510, 2605)), encoding="utf-8"
)

# ---- mod.rs：入口/UDTF 层（1-418 原样）+ 子模块声明 ----
(OUT / "mod.rs").write_text(seg(1, 418) + MOD_TAIL, encoding="utf-8")

# ---- 测试文件（原名保留 → 模块路径不变）----
tests = [
    ("read_csv_fn_tests", 2607, 3077),
    ("multi_file_order_tests", 3078, 3215),
    ("multibyte_delim_abac_probe", 3216, 3246),
    ("many_bytes_probe", 3247, 3275),
    ("readahead_order_probe", 3276, 3307),
    ("sniffer_pure_tests", 3308, 3481),
    ("read_csv_exec_r15f_tests", 3484, 4505),
]
for name, a, b in tests:
    (OUT / ("%s.rs" % name)).write_text(strip_mod(name, seg(a, b)), encoding="utf-8")

# ---- 校验：拼接无损 ----
total = sum(
    len((OUT / f).read_text(encoding="utf-8").splitlines())
    for f in ["mod.rs", "lex.rs", "pipeline.rs", "promote.rs", "sniff.rs"]
    + ["%s.rs" % n for n, _, _ in tests]
)
print("new files lines:", total, "(orig 4505, 差值 = 新增文件头/声明)")
for f in sorted(p.name for p in OUT.iterdir()):
    n = len((OUT / f).read_text(encoding="utf-8").splitlines())
    print("%4d  %s" % (n, f))
