#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""plan66 S1 · A1 双通道差分语料生成器（corpus/pks-native/differential/）

输入：corpus/pg-regress-slt-norm/ 源语料（plan41 W1-2d / plan63 保真转换，
      期望值载体 = PG upstream expected/*.out）
输出：corpus/pks-native/differential/{diff_int,diff_text,diff_date,diff_float}.slt

oracle（不调用引擎、不自证，spec §4.4 四要素 + plan66 §一）:
  1. 行数据 = 源语料 `statement ok` 的 INSERT 行（PG upstream 真值载体），
     提取时做语义等价规范化（数字去引号/空白/+号）；BC 行、char(n) 尾空格行
     剔除（渲染未验证，见各族头注）。每表另构造 1 行 NULL（三值逻辑覆盖）。
  2. 期望值 = 生成器在行域上对谓词做三值逻辑求值（变换推导 oracle，plan66
     §一类型三）。**不跑引擎取输出**——引擎输出会被 bug 固化成契约。
  3. 双通道：每对 = A 记录（裸投影单表谓词 → is_complex_statement=false →
     DSQP 快路径）+ B 记录（CTE/派生表/DISTINCT/表达式别名四形态之一 →
     is_complex_statement=true → DataFusion 兜底）。两条记录共享同一期望块：
     两侧必须同时命中外部真值，任一侧漂移即 red（差分互证落盘形态）。
  4. 路由 pin：每条记录头部 `# route: a=dsqp` / `# route: b=df shape=...`；
     tests/dualpath_route_pin_tests.rs 用真实仲裁代码（is_complex_statement +
     translate_statement_to_dsqp）复验 pin，防仲裁变更后静默换路（假绿）。

四族（75 对/族，共 300 对）:
  int   ← INT2_TBL / INT4_TBL / INT8_TBL（00_test_setup.slt）
  text  ← TEXT_TBL / VARCHAR_TBL（00_test_setup.slt）+ 构造 DIFF_TEXT_TBL
  date  ← DATE_TBL（date.slt）
  float ← 构造 DIFF_DYADIC8_TBL / DIFF_DYADIC4_TBL（二元精确值域，k/2^m）
          + FLOAT4_TBL / FLOAT8_TBL 的可证谓词（源表非二元精确值只允许
          进入空集/仅 0.0 命中的谓词——spec §1.4 例外三，生成侧机械化守卫）

再生成：py scripts/slt_dualpath_gen.py
仅预览计数：py scripts/slt_dualpath_gen.py --dry-run
仅跑规则单测：py scripts/slt_dualpath_gen.py --selftest
"""

from __future__ import annotations

import argparse
import math
import re
import struct
import sys
from dataclasses import dataclass
from fractions import Fraction
from pathlib import Path
from typing import Callable, Iterator, Optional

ROOT = Path(__file__).resolve().parent.parent
NORM_DIR = ROOT / "corpus" / "pg-regress-slt-norm"
OUT_DIR = ROOT / "corpus" / "pks-native" / "differential"

PAIRS_PER_FAMILY = 75
GEN_VERSION = "v4 (2026-10-23, plan66 S10——text 范围类 + decimal/timestamp 两族)"

Row = tuple
Matcher = Callable[[Row], bool]
Predicate = tuple  # (where_sql | None, matcher, note)

BOOL_LIT = {"t": "TRUE", "true": "TRUE", "True": "TRUE", "f": "FALSE", "false": "FALSE", "False": "FALSE", "FALSE": "FALSE"}


# ═══════════════════════════════════════════════════════════════════════════
# 源语料解析（仅 statement ok 记录；statement error 的 INSERT 不入行域）
# ═══════════════════════════════════════════════════════════════════════════


def scan_statement_ok(path: Path) -> list[str]:
    """按 `statement ok` 切出语句文本（到该语句第一个 `;` 为止）。"""
    lines = path.read_text(encoding="utf-8", errors="replace").split("\n")
    stmts: list[str] = []
    i = 0
    while i < len(lines):
        if lines[i].strip() == "statement ok":
            j = i + 1
            while j < len(lines) and not lines[j].strip():
                j += 1
            buf = []
            while j < len(lines):
                buf.append(lines[j])
                if ";" in lines[j]:
                    break
                j += 1
            stmts.append("\n".join(buf))
            i = j + 1
        else:
            i += 1
    return stmts


_CREATE_RE = re.compile(
    r"^\s*CREATE\s+TABLE\s+([A-Za-z_][A-Za-z0-9_]*)\s*(\(.*\))\s*$", re.S | re.I
)
_INSERT_RE = re.compile(
    r"^\s*INSERT\s+INTO\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:\([^)]*\))?\s*VALUES\s*(.*)$",
    re.S | re.I,
)


def split_items(text: str) -> list[str]:
    """按顶层逗号切分（保留引号内逗号），返回原始条目串。"""
    items, buf, in_str, i, n = [], [], False, 0, len(text)
    while i < n:
        ch = text[i]
        if in_str:
            if ch == "'":
                if i + 1 < n and text[i + 1] == "'":
                    buf.append("''")
                    i += 2
                    continue
                in_str = False
            buf.append(ch)
        elif ch == "'":
            in_str = True
            buf.append(ch)
        elif ch == ",":
            items.append("".join(buf).strip())
            buf = []
        else:
            buf.append(ch)
        i += 1
    if buf:
        items.append("".join(buf).strip())
    return [it for it in items if it]


def parse_value_groups(vals_text: str) -> list[list[str]]:
    """解析 `(v1, v2), (v3, v4)` → 行组列表（引号感知、括号深度感知）。"""
    groups: list[list[str]] = []
    i, n = 0, len(vals_text)
    while i < n:
        if vals_text[i] != "(":
            i += 1
            continue
        depth, j, in_str = 0, i, False
        while j < n:
            ch = vals_text[j]
            if in_str:
                if ch == "'":
                    if j + 1 < n and vals_text[j + 1] == "'":
                        j += 2
                        continue
                    in_str = False
            elif ch == "'":
                in_str = True
            elif ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
                if depth == 0:
                    groups.append(split_items(vals_text[i + 1 : j]))
                    break
            j += 1
        i = j + 1
    return groups


def load_source(path: Path) -> tuple[dict[str, str], dict[str, list[list[str]]]]:
    """返回 ({表名: CREATE 单行文本}, {表名: [行组...]}) —— 仅 statement ok。"""
    creates: dict[str, str] = {}
    inserts: dict[str, list[list[str]]] = {}
    for stmt in scan_statement_ok(path):
        s = stmt.strip().rstrip(";").strip()
        m = _CREATE_RE.match(s)
        if m:
            creates[m.group(1).upper()] = re.sub(r"\s+", " ", s)
            continue
        m = _INSERT_RE.match(s)
        if m:
            inserts.setdefault(m.group(1).upper(), []).extend(parse_value_groups(m.group(2)))
    return creates, inserts


# ═══════════════════════════════════════════════════════════════════════════
# 字面量 ↔ 值
# ═══════════════════════════════════════════════════════════════════════════


def _unquote(raw: str) -> str:
    t = raw.strip()
    if len(t) >= 2 and t[0] == "'" and t[-1] == "'":
        return t[1:-1].replace("''", "'")
    return t


def conv_int(raw: str) -> Optional[int]:
    if raw.strip().upper() == "NULL":
        return None
    t = _unquote(raw).strip()
    if t.startswith("+"):
        t = t[1:]
    return int(t)


def conv_text(raw: str) -> Optional[str]:
    if raw.strip().upper() == "NULL":
        return None
    return _unquote(raw)


def conv_bool(raw: str) -> Optional[bool]:
    """`bool 't'` / 'TRUE' / 'f' → Python bool；NULL → None。"""
    t = _unquote(raw).strip()
    # 源语句形态 `bool 't'`：剥 bool 前缀
    m = re.match(r"(?i)^bool\s+'(.+)'$", t)
    if m:
        t = m.group(1)
    if t.upper() == "NULL":
        return None
    if t.lower() in ("t", "true", "1"):
        return True
    if t.lower() in ("f", "false", "0"):
        return False
    raise ValueError(f"not a bool literal: {raw!r}")


def conv_float(raw: str) -> Optional[float]:
    if raw.strip().upper() == "NULL":
        return None
    return float(_unquote(raw).strip())


def sql_literal(v, typ: str) -> str:
    if v is None:
        return "NULL"
    if typ == "int":
        return str(int(v))
    if typ == "float":
        return float_lit(v)
    if typ == "decimal":
        # 两位小数定长字面量（与 DECIMAL(10,2) 存储 scale 对齐；S10）
        return f"{float(v):.2f}"
    if typ == "bool":
        return "TRUE" if v else "FALSE"
    return "'" + str(v).replace("'", "''") + "'"


def float_lit(v) -> str:
    """行域字面量：最短往返表示（与源行语义等价；0.0 保留小数形态）。"""
    return repr(float(v))


def render_float(v) -> str:
    """期望值渲染：整值去 `.0`（与 sweep norm_line 同规则），其余最短往返。"""
    f = float(v)
    if f == int(f) and abs(f) < 1e15:
        return str(int(f))
    return repr(f)


def render_value(v, typ: str) -> str:
    if v is None:
        return "NULL"
    if typ == "int":
        return str(int(v))
    if typ == "float":
        return render_float(v)
    if typ == "decimal":
        # 两位小数定长渲染（DECIMAL(10,2)；A/B 两侧探针实锤同为 "0.25" 形态）
        return f"{float(v):.2f}"
    if typ == "bool":
        # 本 runner 的布尔渲染口径：SQLite 语义 1/0（pairs_v3/v4 同口径）
        return "1" if v else "0"
    return str(v)


def is_pow2(d: int) -> bool:
    return d > 0 and (d & (d - 1)) == 0


def column_finite(literal: str, col_type: str) -> bool:
    """字面量在目标列类型下是否落为有限非零替换值（BATCH-104 §三 守卫）。

    float4 溢出（'10e70' ≫ 3.4e38）在本引擎静默存成 0.0——整行不入行域；
    下溢归零同理。float8 溢出（'1e400' → inf）不可断言。
    """
    try:
        v = float(literal)
    except (TypeError, ValueError):
        return True
    if col_type == "float4":
        try:
            back = struct.unpack("<f", struct.pack("<f", v))[0]
        except OverflowError:
            return False
        if not math.isfinite(back):
            return False
        return not (back == 0.0 and v != 0.0)
    if col_type == "float8":
        return math.isfinite(v)
    return True


def dyadic_stable(value: float, literal: str) -> bool:
    """二元精确且字面量与 double 值严格相等（spec §1.4 例外三的机械化）。

    - `0.0 / 0.5 / -2.25 / 101.5` → 字面量与存储值相等且分母为 2 的幂 → 可断言；
    - `-34.84` → 字面量与存储 double 不等（分母含 5）→ 不可断言；
    - `1.2345678901234e+20` → 超出 2^53，字面量≠存储值 → 不可断言。
    """
    try:
        lit = Fraction(literal.strip())
        got = Fraction(float(value))
    except (ValueError, ZeroDivisionError):
        return False
    return got == lit and is_pow2(lit.denominator)


# ═══════════════════════════════════════════════════════════════════════════
# 表规格
# ═══════════════════════════════════════════════════════════════════════════


@dataclass
class TableSpec:
    name: str
    cols: list[str]
    types: list[str]  # 'int' | 'text' | 'date' | 'float' | 'bool'
    create_sql: str
    rows: list[Row]
    provenance: str
    row_literals: Optional[list[list[str]]] = None  # float 族二元精确守卫用
    note: str = ""

    def literal_rows(self) -> list[list[str]]:
        if self.row_literals is not None:
            return self.row_literals
        return [[sql_literal(v, t) for v, t in zip(r, self.types)] for r in self.rows]


# ═══════════════════════════════════════════════════════════════════════════
# 族表构造
# ═══════════════════════════════════════════════════════════════════════════


def _rows_from_inserts(
    inserts: dict[str, list[list[str]]], table: str, convs: list[Callable]
) -> list[tuple]:
    out: list[tuple] = []
    for row in inserts.get(table, []):
        if len(row) != len(convs):
            continue
        out.append(tuple(c(x) for c, x in zip(convs, row)))
    return out


def build_int_tables() -> list[TableSpec]:
    creates, inserts = load_source(NORM_DIR / "00_test_setup.slt")
    prov = "corpus/pg-regress-slt-norm/00_test_setup.slt（PG upstream 保真行）"
    tables = []
    for tname in ("INT2_TBL", "INT4_TBL"):
        rows = _rows_from_inserts(inserts, tname, [conv_int])
        rows.append((None,))
        tables.append(
            TableSpec(tname, ["f1"], ["int"], creates[tname], rows, prov, note="末行 NULL 为构造行")
        )
    rows = _rows_from_inserts(inserts, "INT8_TBL", [conv_int, conv_int])
    rows.append((None, None))
    tables.append(
        TableSpec("INT8_TBL", ["q1", "q2"], ["int", "int"], creates["INT8_TBL"], rows, prov, note="末行 NULL 为构造行")
    )
    return tables


def build_text_tables() -> list[TableSpec]:
    creates, inserts = load_source(NORM_DIR / "00_test_setup.slt")
    prov = "corpus/pg-regress-slt-norm/00_test_setup.slt（PG upstream 保真行）"
    # VARCHAR_TBL 源行 'abcd    '（char(n) 尾空格语义）剔除：引擎截断/保尾空格
    # 行为未证，不入 MVP 行域（见文件头注）。
    varchar_rows = [
        r for r in _rows_from_inserts(inserts, "VARCHAR_TBL", [conv_text]) if r[0] != "abcd    "
    ]
    text_rows = _rows_from_inserts(inserts, "TEXT_TBL", [conv_text])
    text_rows.append((None,))
    varchar_rows.append((None,))
    constructed = [
        ("alpha",),
        ("beta",),
        ("gamma",),
        ("delta",),
        ("omega",),
        ("Alpha",),
        ("zeta",),
        ("x y z",),
        (None,),
    ]
    return [
        TableSpec("TEXT_TBL", ["f1"], ["text"], creates["TEXT_TBL"], text_rows, prov, note="末行 NULL 为构造行"),
        TableSpec(
            "VARCHAR_TBL",
            ["f1"],
            ["text"],
            creates["VARCHAR_TBL"],
            varchar_rows,
            prov,
            note="末行 NULL 为构造行；源行 'abcd    ' 剔除（尾空格语义入域风险）",
        ),
        TableSpec(
            "DIFF_TEXT_TBL",
            ["f1"],
            ["text"],
            "CREATE TABLE DIFF_TEXT_TBL(f1 text)",
            constructed,
            "构造表（string 域扩面：大小写/空格/空域 NOT IN 面；oracle 同行域求值）",
        ),
    ]


def build_bool_tables() -> list[TableSpec]:
    creates, inserts = load_source(NORM_DIR / "boolean.slt")
    prov = "corpus/pg-regress-slt-norm/boolean.slt（PG upstream 保真行）"
    # conv_bool 对非布尔字面量（bool 'XXX'）抛 ValueError——源语料 PG expected
    # 实际 4 行 f（该插入在 upstream 静默失败），非布尔行剔除不入行域。
    def safe_rows(table: str) -> list[tuple]:
        out: list[tuple] = []
        for row in inserts.get(table, []):
            try:
                out.append(tuple(conv_bool(x) for x in row))
            except ValueError:
                continue
        return out

    t1 = safe_rows("BOOLTBL1")
    t1.append((None,))
    t2 = safe_rows("BOOLTBL2")
    t2.append((None,))
    # BOOLTBL1 的 CREATE 在源语料被前一 statement ok 多行块吸走（块首语句无
    # 分号，扫描吃到 CREATE 行尾的 ';'）——不通用化改扫描器（其余族行为已
    # 验证锁定），此处手写等价 DDL（bool 单列，与源 schema 同构）。
    ddl1 = creates.get("BOOLTBL1", "CREATE TABLE BOOLTBL1 (f1 bool)")
    ddl2 = creates.get("BOOLTBL2", "CREATE TABLE BOOLTBL2 (f1 bool)")
    return [
        TableSpec(
            "BOOLTBL1", ["f1"], ["bool"], ddl1, t1, prov,
            note="末行 NULL 为构造行；非布尔字面量行剔除（bool 'XXX' upstream 静默失败）",
        ),
        TableSpec(
            "BOOLTBL2", ["f1"], ["bool"], ddl2, t2, prov,
            note="末行 NULL 为构造行；非布尔字面量行剔除（同上）",
        ),
    ]


def build_date_tables() -> list[TableSpec]:
    creates, inserts = load_source(NORM_DIR / "date.slt")
    rows = _rows_from_inserts(inserts, "DATE_TBL", [conv_text])
    # BC 行剔除（'2040-04-10 BC' 渲染/比较未验证）
    rows = [r for r in rows if not (r[0] and " BC" in r[0])]
    # 无效历法日期剔除（非闰年 2/29：源语料 statement ok，引擎接受但存储后
    # 不参与任何范围比较——COUNT 可见/过滤不可见的分裂态，BATCH-104 §二）
    rows = [r for r in rows if r[0] != "1997-02-29"]
    rows.append((None,))
    # 构造边界表（BATCH-104 §一·B 修复后扩面）：源表 15 个日期全唯一，
    # 等值类缺口在"重复值（多行命中）/纪元零点/闰世纪/远期"——这些形态
    # 直接决定点查是 1 行还是 N 行（rowsort 可判定）。
    boundary_rows = [
        ("1900-01-01",),
        ("1969-12-31",),   # 纪元前（days<0）
        ("1970-01-01",),   # 纪元零点
        ("1970-01-01",),   # 重复值：eq 应 2 行
        ("1970-01-02",),
        ("1999-12-31",),
        ("2000-02-29",),   # 400 年闰世纪
        ("2000-02-29",),   # 重复值
        ("2000-03-01",),
        ("2100-02-28",),   # 100 年非闰世纪（2100-02-29 不存在）
        ("2100-03-01",),
        ("2262-04-11",),   # 远期边界
        (None,),
    ]
    return [
        TableSpec(
            "DATE_TBL",
            ["f1"],
            ["date"],
            creates["DATE_TBL"],
            rows,
            "corpus/pg-regress-slt-norm/date.slt（PG upstream 保真行）",
            note=(
                "BC 行剔除（渲染未验证）；无效历法日期 '1997-02-29' 剔除（BATCH-104 §二）；"
                "末行 NULL 为构造行"
            ),
        ),
        TableSpec(
            "DIFF_DATE_BOUNDARY",
            ["f1"],
            ["date"],
            "CREATE TABLE DIFF_DATE_BOUNDARY(f1 date)",
            boundary_rows,
            "构造表（date 边界：负日序/纪元零点/闰世纪/重复值/远期；oracle 同行域求值）",
            note="构造行；重复日期用于等值多行命中，末行 NULL 为构造行",
        ),
    ]


def build_decimal_tables() -> list[TableSpec]:
    """decimal 族（plan66 S10）：构造 DECIMAL(10,2) 夹具。

    值域取二元精确两位小数（0.25/0.50/1.25/2.50/5.00/10.00）——f64 精确
    表示，等值/范围字面量与存储 scale 2 对齐；探针实锤 A（storage）与
    B（DF）两侧渲染同为 "0.25" 形态、range/eq/between 计数一致。
    """
    rows = [
        (1, 0.25),
        (2, 0.50),
        (3, 1.25),
        (4, 2.50),
        (5, 5.00),
        (6, 10.00),
        (7, 0.25),   # 重复值：eq/IN 应 2 行命中
        (8, None),
    ]
    return [
        TableSpec(
            "DIFF_DEC",
            ["id", "f1"],
            ["int", "decimal"],
            "CREATE TABLE DIFF_DEC(id BIGINT PRIMARY KEY, f1 DECIMAL(10,2))",
            rows,
            "构造表（decimal 两位小数二元精确域；oracle 同行域求值）",
            note="重复值 0.25（eq/IN 多行命中）；末行 NULL 为构造行",
        ),
    ]


def build_timestamp_tables() -> list[TableSpec]:
    """timestamp 族（plan66 S10）：构造夹具，时间列**仅入 WHERE 不投影**。

    探针实锤（2026-10-23）：A 面 storage 渲染 "1996-02-28 00:00:00"（空格
    分隔），B 面 DF 渲染 "1996-02-28T00:00:00"（T 分隔）——投影时间列会
    造双通道渲染假红；故投影 id（整数），时间列只承载过滤语义对拍。
    ISO 定长串字典序 = 时序（同日不同时刻/闰日/远期边界可判定）。
    """
    rows = [
        (1, "1970-01-01 00:00:00"),   # 纪元零点
        (2, "1996-02-28 00:00:00"),
        (3, "1996-02-28 23:59:59"),   # 同日不同时刻
        (4, "1996-02-29 00:00:00"),   # 闰日
        (5, "1997-03-01 00:00:00"),
        (6, "2262-04-11 23:47:16"),   # 远期边界（PG timestamp 上限域）
        (7, "1996-02-28 00:00:00"),   # 重复值
        (8, None),
    ]
    return [
        TableSpec(
            "DIFF_TS",
            ["id"],
            ["int", "timestamp"],
            "CREATE TABLE DIFF_TS(id BIGINT PRIMARY KEY, f1 TIMESTAMP)",
            rows,
            "构造表（timestamp 过滤域：纪元零点/闰日/同日不同时刻/重复值/远期；oracle 同行域求值）",
            note="时间列仅入 WHERE（渲染面 A/B 分叉，探针实锤）；重复值 1996-02-28 00:00:00；末行 NULL 为构造行",
        ),
    ]


def build_float_tables() -> list[TableSpec]:
    creates, inserts = load_source(NORM_DIR / "00_test_setup.slt")
    f4_creates, f4_inserts = load_source(NORM_DIR / "float4.slt")
    prov = "corpus/pg-regress-slt-norm/00_test_setup.slt（PG upstream 保真行）"

    def rows_with_literals(table, src_inserts, col_type):
        rows, lits, dropped = [], [], []
        for raw_row in src_inserts.get(table, []):
            if len(raw_row) != 1:
                continue
            raw = raw_row[0]
            lit = _unquote(raw).strip()
            # BATCH-104 §三：目标类型下溢出/下溢归零的字面量不可入行域
            #（float4 '10e70' 在本引擎静默存成 0.0）。
            if not column_finite(lit, col_type):
                dropped.append(lit)
                continue
            rows.append((conv_float(raw),))
            lits.append([lit])
        return rows, lits, dropped

    f8_rows, f8_lits, f8_dropped = rows_with_literals("FLOAT8_TBL", inserts, "float8")
    f4_rows, f4_lits, f4_dropped = rows_with_literals("FLOAT4_TBL", f4_inserts, "float4")
    f8_rows.append((None,))
    f8_lits.append(["NULL"])
    f4_rows.append((None,))
    f4_lits.append(["NULL"])
    drop_note = ""
    if f4_dropped:
        drop_note = f"；溢出字面量行剔除 {f4_dropped}（BATCH-104 §三）"
    if f8_dropped:
        drop_note += f"；非有限字面量行剔除 {f8_dropped}"

    dy8 = [0.0, 0.25, 0.5, -0.5, 2.25, -2.25, 64.0, -128.0, 101.5, None]
    dy4 = [0.5, 1.0, 1.5, 2.5, -4.75, 8.0, None]

    def dy_lits(vals):
        return [["NULL"] if v is None else [repr(float(v))] for v in vals]

    return [
        TableSpec(
            "FLOAT8_TBL", ["f1"], ["float"], creates["FLOAT8_TBL"], f8_rows, prov,
            row_literals=f8_lits,
            note="末行 NULL 为构造行；非二元精确值只允许入空集谓词（守卫机械化）" + drop_note,
        ),
        TableSpec(
            "FLOAT4_TBL", ["f1"], ["float"], f4_creates["FLOAT4_TBL"], f4_rows,
            "corpus/pg-regress-slt-norm/float4.slt（PG upstream 保真行）",
            row_literals=f4_lits, note="末行 NULL 为构造行；同 FLOAT8 守卫" + drop_note,
        ),
        TableSpec(
            "DIFF_DYADIC8_TBL", ["f1"], ["float"], "CREATE TABLE DIFF_DYADIC8_TBL(f1 float8)",
            [(v,) for v in dy8], "构造表（二元精确值域 k/2^m——spec §1.4 例外三）",
            row_literals=dy_lits(dy8),
        ),
        TableSpec(
            "DIFF_DYADIC4_TBL", ["f1"], ["float"], "CREATE TABLE DIFF_DYADIC4_TBL(f1 float4)",
            [(v,) for v in dy4], "构造表（二元精确值域，float4 舍入安全：0.5 步长）",
            row_literals=dy_lits(dy4),
        ),
    ]


# ═══════════════════════════════════════════════════════════════════════════
# 谓词流（三值逻辑：NULL 行不命中一切值谓词，仅 IS NULL 命中）
# ═══════════════════════════════════════════════════════════════════════════


def _nonnull(vals: list) -> list:
    return sorted({v for v in vals if v is not None})


def _ascii_domain(vals: list) -> bool:
    """范围谓词 ASCII 门（plan66 S10）：字符串范围 oracle 用字节序；非 ASCII
    值在 PG 默认 en_US 排序下字节序 ≠ 语言序，oracle 有歧义——非 ASCII 行域
    不生成范围类谓词（宁缺毋滥）。本引擎无 collation 层，DSQP/DF 同为字节序，
    ASCII 域上字节序 = C locale = en_US 一致序。"""
    return all(v is None or v.isascii() for v in vals)


def _int_uniq(spec: TableSpec, col: int = 0) -> list[int]:
    return _nonnull([r[col] for r in spec.rows])


def pred_stream_int(spec: TableSpec) -> Iterator[Predicate]:
    c = spec.cols[0]
    uniq = _int_uniq(spec)
    lo, hi = uniq[0], uniq[-1]
    for v in uniq:
        yield (f"{c} = {v}", lambda r, v=v: r[0] is not None and r[0] == v, f"eq {c}={v}")
    for m in (lo - 1, hi + 1, 999999999):
        yield (f"{c} = {m}", lambda r, m=m: r[0] is not None and r[0] == m, f"eq miss {c}={m}")
    for v in uniq[:2]:
        yield (f"{c} <> {v}", lambda r, v=v: r[0] is not None and r[0] != v, f"ne {c}={v}")
    for v in (0, uniq[1] if len(uniq) > 1 else lo):
        yield (f"{c} < {v}", lambda r, v=v: r[0] is not None and r[0] < v, f"lt {c}<{v}")
        yield (f"{c} >= {v}", lambda r, v=v: r[0] is not None and r[0] >= v, f"ge {c}>={v}")
        yield (f"{c} <= {v}", lambda r, v=v: r[0] is not None and r[0] <= v, f"le {c}<={v}")
        yield (f"{c} > {v}", lambda r, v=v: r[0] is not None and r[0] > v, f"gt {c}>{v}")
    for i in range(min(3, len(uniq) - 1)):
        a, b = uniq[i], uniq[i + 1]
        yield (
            f"{c} BETWEEN {a} AND {b}",
            lambda r, a=a, b=b: r[0] is not None and a <= r[0] <= b,
            f"between {a}..{b}",
        )
    for i in range(min(3, len(uniq) - 1)):
        a, b = uniq[i], uniq[-1 - i]
        yield (
            f"{c} IN ({a}, {b})",
            lambda r, a=a, b=b: r[0] is not None and r[0] in (a, b),
            f"in ({a},{b})",
        )
    yield (
        f"{c} NOT IN ({lo}, {hi})",
        lambda r, a=lo, b=hi: r[0] is not None and r[0] not in (a, b),
        f"not in ({lo},{hi})",
    )
    a, b = uniq[0], uniq[-1]
    yield (
        f"{c} >= {a} AND {c} <= {b}",
        lambda r, a=a, b=b: r[0] is not None and a <= r[0] <= b,
        "and 区间合取（DSQP AND 合并不触发 OR 互斥）",
    )
    yield (
        f"{c} = {a} OR {c} = {b}",
        lambda r, a=a, b=b: r[0] is not None and r[0] in (a, b),
        "or 顶层析取",
    )
    yield (f"{c} IS NULL", lambda r: r[0] is None, "is null（构造 NULL 行）")
    yield (f"{c} IS NOT NULL", lambda r: r[0] is not None, "is not null")
    yield (None, lambda r: True, "no where 全表投影")


def pred_stream_int8(spec: TableSpec) -> Iterator[Predicate]:
    q1, q2 = spec.cols
    u1 = _nonnull([r[0] for r in spec.rows])
    u2 = _nonnull([r[1] for r in spec.rows])
    for v in u1:
        yield (f"{q1} = {v}", lambda r, v=v: r[0] is not None and r[0] == v, f"eq {q1}={v}")
    for v in u2:
        yield (f"{q2} = {v}", lambda r, v=v: r[1] is not None and r[1] == v, f"eq {q2}={v}")
    for m in (u1[0] - 1, u1[-1] + 1):
        yield (f"{q1} = {m}", lambda r, m=m: r[0] is not None and r[0] == m, f"eq miss {q1}={m}")
    yield (f"{q2} = 999999999999999999",
           lambda r: r[1] is not None and r[1] == 999999999999999999, "eq miss q2 大整数")
    for v in u1[:2]:
        yield (f"{q1} <> {v}", lambda r, v=v: r[0] is not None and r[0] != v, f"ne {q1}={v}")
    for v in (0, u1[1]):
        yield (f"{q1} > {v}", lambda r, v=v: r[0] is not None and r[0] > v, f"gt {q1}>{v}")
        yield (f"{q2} >= {v}", lambda r, v=v: r[1] is not None and r[1] >= v, f"ge {q2}>={v}")
    a, b = u1[-1], u1[-2]
    yield (f"{q1} BETWEEN {b} AND {a}",
           lambda r, a=a, b=b: r[0] is not None and b <= r[0] <= a, f"between q1 {b}..{a}")
    c, d = u2[0], u2[1]
    yield (f"{q2} BETWEEN {c} AND {d}",
           lambda r, c=c, d=d: r[1] is not None and c <= r[1] <= d, f"between q2 {c}..{d}")
    yield (f"{q1} IN ({u1[0]}, {u1[-1]})",
           lambda r, a=u1[0], b=u1[-1]: r[0] is not None and r[0] in (a, b), "in q1")
    yield (f"{q2} IN ({u2[0]}, {u2[-1]})",
           lambda r, a=u2[0], b=u2[-1]: r[1] is not None and r[1] in (a, b), "in q2")
    yield (f"{q1} NOT IN ({u1[0]}, {u1[-1]})",
           lambda r, a=u1[0], b=u1[-1]: r[0] is not None and r[0] not in (a, b), "not in q1")
    yield (f"{q1} >= {u1[0]} AND {q2} >= {u2[0]}",
           lambda r: r[0] is not None and r[1] is not None and r[0] >= u1[0] and r[1] >= u2[0],
           "and 双列合取")
    yield (f"{q1} = {u1[0]} OR {q2} = {u2[0]}",
           lambda r: (r[0] is not None and r[0] == u1[0]) or (r[1] is not None and r[1] == u2[0]),
           "or 双列析取")
    yield (f"{q1} IS NULL", lambda r: r[0] is None, "is null q1（构造 NULL 行）")
    yield (f"{q2} IS NOT NULL", lambda r: r[1] is not None, "is not null q2")
    yield (f"{q1} = {u1[0]} AND {q2} = {u2[0]}",
           lambda r: r[0] == u1[0] and r[1] == u2[0], "and 双列点查")
    yield (None, lambda r: True, "no where 全表投影")


def _sql_like_to_regex(pat: str) -> re.Pattern:
    """SQL LIKE（% → .*，_ → .，其余字符转义）→ fullmatch regex。"""
    parts = []
    for ch in pat:
        if ch == "%":
            parts.append(".*")
        elif ch == "_":
            parts.append(".")
        else:
            parts.append(re.escape(ch))
    return re.compile("".join(parts), re.S)


def pred_stream_text(spec: TableSpec) -> Iterator[Predicate]:
    c = spec.cols[0]
    uniq = _nonnull([r[0] for r in spec.rows])
    for v in uniq:
        yield (f"{c} = {sql_literal(v, 'text')}",
               lambda r, v=v: r[0] == v, f"eq {v!r}")
    for m in ("zzz_nohit", "AAA"):
        yield (f"{c} = {sql_literal(m, 'text')}",
               lambda r, m=m: r[0] == m, f"eq miss {m!r}")
    for v in uniq[:2]:
        yield (f"{c} <> {sql_literal(v, 'text')}",
               lambda r, v=v: r[0] is not None and r[0] != v, f"ne {v!r}")
    for pat in ("%", f"{uniq[0][:1]}%", "%a%", "%e", "_oh!"):
        rx = _sql_like_to_regex(pat)
        yield (f"{c} LIKE {sql_literal(pat, 'text')}",
               lambda r, rx=rx: r[0] is not None and rx.fullmatch(r[0]) is not None,
               f"like {pat!r}")
    if len(uniq) >= 2:
        a, b = uniq[0], uniq[-1]
        yield (f"{c} IN ({sql_literal(a, 'text')}, {sql_literal(b, 'text')})",
               lambda r, a=a, b=b: r[0] in (a, b), f"in ({a!r},{b!r})")
        yield (f"{c} NOT IN ({sql_literal(a, 'text')})",
               lambda r, a=a: r[0] is not None and r[0] != a, f"not in ({a!r})")
        # 范围类恢复（plan66 S10，BATCH-104 §一 retire_when 兑现）：FilterOp
        # Str* 字符串范围变体已落地（S9），文本列 lt/le/gt/ge/BETWEEN/AND 区间
        # 走字典序。**collation 语义声明**：本引擎无 collation 层，DSQP
        # （Rust String Ord）与 DF（Arrow UTF-8 字节序）同为字节序；语料
        # 行域经 ASCII 门守卫（非 ASCII 值不生成范围谓词）——ASCII 域上
        # 字节序 = C locale，与 PG 默认 en_US 排序在 ASCII 上一致，oracle
        # 无歧义。retire_when：引擎引入 collation 支持时重评审。
        if _ascii_domain([r[0] for r in spec.rows]):
            if len(uniq) >= 2:
                lo, hi = sorted((uniq[0], uniq[-1]))
                yield (f"{c} < {sql_literal(hi, 'text')}",
                       lambda r, hi=hi: r[0] is not None and r[0] < hi, f"lt {hi!r}")
                yield (f"{c} <= {sql_literal(lo, 'text')}",
                       lambda r, lo=lo: r[0] is not None and r[0] <= lo, f"le {lo!r}")
                yield (f"{c} > {sql_literal(lo, 'text')}",
                       lambda r, lo=lo: r[0] is not None and r[0] > lo, f"gt {lo!r}")
                yield (f"{c} >= {sql_literal(hi, 'text')}",
                       lambda r, hi=hi: r[0] is not None and r[0] >= hi, f"ge {hi!r}")
                yield (f"{c} BETWEEN {sql_literal(lo, 'text')} AND {sql_literal(hi, 'text')}",
                       lambda r, lo=lo, hi=hi: r[0] is not None and lo <= r[0] <= hi,
                       f"between {lo!r}..{hi!r}")
                yield (f"{c} NOT BETWEEN {sql_literal(lo, 'text')} AND {sql_literal(hi, 'text')}",
                       lambda r, lo=lo, hi=hi: r[0] is not None and not (lo <= r[0] <= hi),
                       f"not between {lo!r}..{hi!r}")
                yield (f"{c} >= {sql_literal(lo, 'text')} AND {c} <= {sql_literal(hi, 'text')}",
                       lambda r, lo=lo, hi=hi: r[0] is not None and lo <= r[0] <= hi,
                       f"and 区间 {lo!r}..{hi!r}")
            yield (f"{c} < 'zzzz'", lambda r: r[0] is not None and r[0] < "zzzz",
                   "lt miss 'zzzz'（全命中非 NULL）")
            yield (f"{c} > 'zzzz'", lambda r: False, "gt miss 'zzzz'（恒空集）")
        yield (f"{c} = {sql_literal(a, 'text')} OR {c} = {sql_literal(b, 'text')}",
               lambda r, a=a, b=b: r[0] in (a, b), "or 析取")
    # 扩面模板（保证每表流长 ≥30：三表轮转可达 75 对）
    for pat in ("%z%", "h%", "%x y%", "alph_"):
        rx = _sql_like_to_regex(pat)
        yield (f"{c} NOT LIKE {sql_literal(pat, 'text')}",
               lambda r, rx=rx: r[0] is not None and rx.fullmatch(r[0]) is None,
               f"not like {pat!r}")
    for m in ("mmm_nohit", "beta2"):
        yield (f"{c} = {sql_literal(m, 'text')}",
               lambda r, m=m: r[0] == m, f"eq miss {m!r}")
    for v in uniq[-2:]:
        yield (f"{c} <> {sql_literal(v, 'text')}",
               lambda r, v=v: r[0] is not None and r[0] != v, f"ne {v!r}")
    if len(uniq) >= 3:
        picks = (uniq[0], uniq[1], uniq[-1])
        picks_sql = ", ".join(sql_literal(p, "text") for p in picks)
        yield (f"{c} IN ({picks_sql})", lambda r, picks=picks: r[0] in picks, f"in 三选 {picks}")
        yield (f"{c} = {sql_literal(uniq[0], 'text')} OR {c} = {sql_literal(uniq[1], 'text')}"
               f" OR {c} = {sql_literal(uniq[-1], 'text')}",
               lambda r, picks=picks: r[0] in picks, "or 三支析取")
    yield (f"{c} IS NULL", lambda r: r[0] is None, "is null（构造 NULL 行）")
    yield (f"{c} IS NOT NULL", lambda r: r[0] is not None, "is not null")
    yield (None, lambda r: True, "no where 全表投影")


def pred_stream_bool(spec: TableSpec) -> Iterator[Predicate]:
    """bool 族谓词流：等值/IS NULL/IS NOT NULL/IN/NOT IN/OR/AND（三值逻辑覆盖）。

    渲染口径：本 runner 布尔渲染 1/0（SQLite 语义，pairs_v3/v4 布尔等价同口径）；
    字面量形态 TRUE/FALSE（生成器统一出口，避免 PG 't'/'f' 方言渲染面）。
    """
    c = spec.cols[0]
    yield (f"{c} = TRUE", lambda r: r[0] is True, "eq TRUE")
    yield (f"{c} = FALSE", lambda r: r[0] is False, "eq FALSE")
    yield (f"{c} <> TRUE", lambda r: r[0] is not None and r[0] is not True, "ne TRUE")
    yield (f"{c} <> FALSE", lambda r: r[0] is not None and r[0] is not False, "ne FALSE")
    yield (f"{c} IS NULL", lambda r: r[0] is None, "is null（构造 NULL 行）")
    yield (f"{c} IS NOT NULL", lambda r: r[0] is not None, "is not null")
    yield (f"{c} IN (TRUE, FALSE)", lambda r: r[0] is not None, "in 双值（全非 NULL 命中）")
    yield (f"{c} NOT IN (TRUE)", lambda r: r[0] is not None and r[0] is not True, "not in TRUE")
    yield (f"{c} NOT IN (FALSE)", lambda r: r[0] is not None and r[0] is not False, "not in FALSE")
    yield (f"{c} = TRUE OR {c} = FALSE", lambda r: r[0] is not None, "or 双支析取（全非 NULL）")
    yield (f"{c} IS NOT NULL AND {c} = TRUE", lambda r: r[0] is True, "and 合取")
    yield (f"{c} IS NOT NULL AND {c} = FALSE", lambda r: r[0] is False, "and 合取 FALSE 支")
    yield (f"NOT ({c} = TRUE)", lambda r: r[0] is not None and r[0] is not True, "not 括号（NULL 行三值逻辑不命中）")
    yield (f"NOT ({c} = FALSE)", lambda r: r[0] is not None and r[0] is not False, "not 括号 FALSE 支")
    yield (f"{c} = TRUE AND {c} = FALSE", lambda r: False, "矛盾合取（恒空集——fail 面）")
    yield (f"{c} = TRUE OR {c} IS NULL", lambda r: r[0] is True or r[0] is None, "or 含 NULL 支")
    yield (f"{c} = FALSE OR {c} IS NULL", lambda r: r[0] is False or r[0] is None, "or 含 NULL 支 FALSE")
    yield (f"{c} IS NULL OR {c} IS NOT NULL", lambda r: True, "or 互补（全表命中）")
    yield (f"{c} IN (TRUE)", lambda r: r[0] is True, "in 单值 TRUE")
    yield (f"{c} IN (FALSE)", lambda r: r[0] is False, "in 单值 FALSE")
    yield (f"{c} NOT IN (TRUE, FALSE)", lambda r: False, "not in 双值（恒空集）")
    yield (f"({c} = TRUE) IS NOT NULL", lambda r: r[0] is not None, "比较结果非 NULL（全非 NULL 命中）")
    yield (f"({c} = TRUE) IS NULL", lambda r: r[0] is None, "比较结果 IS NULL（仅 NULL 行）")
    yield (f"{c} IS TRUE", lambda r: r[0] is True, "IS TRUE 谓词")
    yield (f"{c} IS FALSE", lambda r: r[0] is False, "IS FALSE 谓词")
    yield (f"{c} IS NOT TRUE", lambda r: r[0] is None or r[0] is False, "IS NOT TRUE（FALSE+NULL）")
    yield (f"{c} IS NOT FALSE", lambda r: r[0] is None or r[0] is True, "IS NOT FALSE（TRUE+NULL）")
    yield (f"{c} IS UNKNOWN", lambda r: r[0] is None, "IS UNKNOWN（仅 NULL 行）")
    yield (f"{c} IS NOT UNKNOWN", lambda r: r[0] is not None, "IS NOT UNKNOWN（全非 NULL）")
    yield (None, lambda r: True, "no where 全表投影")


def pred_stream_date(spec: TableSpec) -> Iterator[Predicate]:
    """date 族谓词流。

    ⚠️ BATCH-104 §一（2026-10-21 二修；2026-10-22 S9 三修）：等值类恢复
    （SELECT translator 表名折叠 + DF 值槽修复）。**范围类谓词（< <= > >=
    BETWEEN / NOT BETWEEN / AND 区间）恢复**：FilterOp 新增 Str* 字符串范围
    变体（StrGt/StrGte/StrLt/StrLte/StrBetween，plan66 S9）——parse_numeric_op
    对非数字字符串字面量产字典序算子（此前降级 Between(NaN,NaN) 永假），
    行级 eval 对非字符串行值恒 false（fail-closed）。ISO 8601 日期串字典序
    = 时序，DSQP 面与 DF 面对同一外部真值（行域三值逻辑求值）对拍。

    输出按**类交错**（等值/IN/OR析取/范围/区间 五类轮转各取一条）——target=75
    时五面均衡覆盖，范围类不再被流尾饿死（首版 S9 按类分段输出，75 对全被
    等值面占满，范围类 0 入选——selftest 抓到后改交错）。

    流长：单表 ≥75 条唯一 WHERE（两张 date 表轮转 ≥75 对）。
    """
    groups: list[list[Predicate]] = []
    c = spec.cols[0]
    uniq = _nonnull([r[0] for r in spec.rows])  # ISO 字符串，字典序 = 时序
    n = len(uniq)
    if n == 0:
        yield (None, lambda r: True, "no where 全表投影")
        return
    pick = lambda i: uniq[i % n]  # noqa: E731 — 小表（selftest 4 值）安全取模
    # 五类谓词分组收集（S9：类交错输出，保证 target=75 时五面均衡覆盖）。
    # 首版按类分段输出：75 对被等值面填满，范围类 0 入选——生成产物无
    # BETWEEN 实测后改交错（本条即修复注记）。
    g_eq: list[Predicate] = []
    g_in: list[Predicate] = []
    g_or: list[Predicate] = []
    g_range: list[Predicate] = []
    g_interval: list[Predicate] = []

    # 等值类（BATCH-104 §一修复后恢复）：eq / eq miss / ne
    for v in uniq:
        g_eq.append((f"{c} = '{v}'", lambda r, v=v: r[0] is not None and r[0] == v, f"eq {v}"))
    for m in ("1949-01-01", "2050-06-15", "2099-12-31"):
        g_eq.append((f"{c} = '{m}'", lambda r, m=m: r[0] is not None and r[0] == m, f"eq miss {m}"))
    for i in range(min(5, n)):
        v = pick(i)
        g_eq.append((f"{c} <> '{v}'", lambda r, v=v: r[0] is not None and r[0] != v, f"ne {v}"))
    g_eq.append((f"{c} <> '1949-01-01'",
                 lambda r: r[0] is not None and r[0] != "1949-01-01", "ne miss 1949-01-01"))
    # IN（多值等值）：域内三选 / 跨域对选 / 域外全 miss
    for a, b, d in ((0, 1, 2), (3, 4, 5), (6, 7, 8), (9, 10, 11)):
        picks = tuple(dict.fromkeys((pick(a), pick(b), pick(d))))
        picks_sql = ", ".join(f"'{p}'" for p in picks)
        g_in.append((f"{c} IN ({picks_sql})",
                     lambda r, picks=picks: r[0] in picks, f"in 三选 {picks[0]}…"))
    for a, b in ((0, n - 1), (1, n - 2)):
        picks = tuple(dict.fromkeys((pick(a), pick(b))))
        picks_sql = ", ".join(f"'{p}'" for p in picks)
        g_in.append((f"{c} IN ({picks_sql})",
                     lambda r, picks=picks: r[0] in picks, f"in 对选 {picks[0]}+{picks[-1]}"))
    g_in.append((f"{c} IN ('1949-01-01', '2050-06-15')",
                 lambda r: r[0] in ("1949-01-01", "2050-06-15"), "in 全 miss"))
    # NOT IN（多值不等值）
    for i in range(min(2, n)):
        v = pick(i)
        g_in.append((f"{c} NOT IN ('{v}')",
                     lambda r, v=v: r[0] is not None and r[0] != v, f"not in ({v})"))
    for a, b in ((0, 1), (2, 3)):
        picks = tuple(dict.fromkeys((pick(a), pick(b))))
        picks_sql = ", ".join(f"'{p}'" for p in picks)
        g_in.append((f"{c} NOT IN ({picks_sql})",
                     lambda r, picks=picks: r[0] is not None and r[0] not in picks,
                     f"not in 对 {picks[0]}+{picks[-1]}"))
    g_in.append((f"{c} NOT IN ('1949-01-01', '2050-06-15')",
                 lambda r: r[0] is not None, "not in 全 miss（全非 NULL 命中）"))
    # OR-of-eq（等值析取）：对选 / 三支
    for a, b in ((0, 1), (2, 3), (4, 5), (0, n - 1)):
        picks = tuple(dict.fromkeys((pick(a), pick(b))))
        if len(picks) < 2:
            continue
        g_or.append((f"{c} = '{picks[0]}' OR {c} = '{picks[1]}'",
                     lambda r, picks=picks: r[0] in picks, f"or 析取 {picks[0]}+{picks[1]}"))
    for a, b, d in ((0, 2, 4), (1, 3, 5)):
        picks = tuple(dict.fromkeys((pick(a), pick(b), pick(d))))
        g_or.append((" OR ".join(f"{c} = '{p}'" for p in picks),
                     lambda r, picks=picks: r[0] in picks, f"or 三支 {picks[0]}…"))
    # 范围类（S9 恢复：FilterOp Str* 字符串范围变体已落地——StrLt/StrLte/
    # StrGt/StrGte/StrBetween 字典序承载，行级 eval 非字符串值恒 false）。
    # lt / le / gt / ge：域内值 + 域外 miss（历史边界 1949/2050）
    for i in range(min(4, n)):
        v = pick(i)
        g_range.append((f"{c} < '{v}'", lambda r, v=v: r[0] is not None and r[0] < v, f"lt {v}"))
        g_range.append((f"{c} <= '{v}'", lambda r, v=v: r[0] is not None and r[0] <= v, f"le {v}"))
        g_range.append((f"{c} > '{v}'", lambda r, v=v: r[0] is not None and r[0] > v, f"gt {v}"))
        g_range.append((f"{c} >= '{v}'", lambda r, v=v: r[0] is not None and r[0] >= v, f"ge {v}"))
    for m in ("1949-01-01", "2050-06-15"):
        g_range.append((f"{c} < '{m}'", lambda r, m=m: r[0] is not None and r[0] < m, f"lt miss {m}"))
        g_range.append((f"{c} >= '{m}'", lambda r, m=m: r[0] is not None and r[0] >= m, f"ge miss {m}"))
    # BETWEEN 闭区间：域内对选 / 全覆盖 / 矛盾区间恒空集
    for a, b in ((0, 2), (1, 4), (3, 6), (5, 8)):
        lo, hi = sorted((pick(a), pick(b)))
        if lo == hi:
            continue
        g_interval.append((f"{c} BETWEEN '{lo}' AND '{hi}'",
                           lambda r, lo=lo, hi=hi: r[0] is not None and lo <= r[0] <= hi,
                           f"between {lo}..{hi}"))
        g_interval.append((f"{c} NOT BETWEEN '{lo}' AND '{hi}'",
                           lambda r, lo=lo, hi=hi: r[0] is not None and not (lo <= r[0] <= hi),
                           f"not between {lo}..{hi}"))
    lo_all, hi_all = min(uniq), max(uniq)
    g_interval.append((f"{c} BETWEEN '{lo_all}' AND '{hi_all}'",
                       lambda r: r[0] is not None and lo_all <= r[0] <= hi_all,
                       f"between 全域 {lo_all}..{hi_all}"))
    g_interval.append((f"{c} NOT BETWEEN '{lo_all}' AND '{hi_all}'",
                       lambda r: r[0] is None, "not between 全域（仅 NULL 行）"))
    g_interval.append((f"{c} BETWEEN '2050-01-01' AND '2049-01-01'",
                       lambda r: False, "between 矛盾区间恒空集"))
    # AND 区间（范围合取，T7 变换的差分面）：开闭端点组合
    for a, b in ((0, 3), (2, 5), (4, 7)):
        lo, hi = sorted((pick(a), pick(b)))
        if lo == hi:
            continue
        g_interval.append((f"{c} >= '{lo}' AND {c} <= '{hi}'",
                           lambda r, lo=lo, hi=hi: r[0] is not None and lo <= r[0] <= hi,
                           f"and 区间闭 {lo}..{hi}"))
        g_interval.append((f"{c} > '{lo}' AND {c} < '{hi}'",
                           lambda r, lo=lo, hi=hi: r[0] is not None and lo < r[0] < hi,
                           f"and 区间开 {lo}..{hi}"))
    # 类交错：每轮从五类各取一条（等值 → 范围 → IN → 区间 → 析取），
    # 保证 target=75 时范围/区间类必入选（首版分段输出的饿死修复）。
    groups.extend([g_eq, g_range, g_in, g_interval, g_or])
    idx = 0
    while any(idx < len(g) for g in groups):
        for g in groups:
            if idx < len(g):
                yield g[idx]
        idx += 1
    # IS NULL / IS NOT NULL / no where（BATCH-104 保留面延续）
    yield (f"{c} IS NULL", lambda r: r[0] is None, "is null（构造 NULL 行）")
    yield (f"{c} IS NOT NULL", lambda r: r[0] is not None, "is not null")
    yield (None, lambda r: True, "no where 全表投影")


def pred_stream_decimal(spec: TableSpec) -> Iterator[Predicate]:
    """decimal 族谓词流（plan66 S10）：两位小数二元精确域，全类谓词。

    字面量统一两位小数形态（0.50 而非 0.5）——与存储 scale 2 对齐；
    探针实锤 f64 等值/范围/区间在 A/B 两侧计数一致。
    """
    c = "f1"
    uniq = _nonnull([r[1] for r in spec.rows])
    lit = lambda v: f"{float(v):.2f}"  # noqa: E731

    def hit(r, f):
        return r[1] is not None and f(r[1])

    for v in uniq:
        yield (f"{c} = {lit(v)}", lambda r, v=v: hit(r, lambda x: x == v), f"eq {lit(v)}")
    for m in (1.00, 99.99):
        yield (f"{c} = {lit(m)}", lambda r, m=m: hit(r, lambda x: x == m), f"eq miss {lit(m)}")
    for v in uniq:
        yield (f"{c} <> {lit(v)}", lambda r, v=v: hit(r, lambda x: x != v), f"ne {lit(v)}")
    yield (f"{c} <> 99.99", lambda r: hit(r, lambda x: x != 99.99), "ne miss 99.99")
    yield (f"{c} IN (0.25, 10.00)",
           lambda r: hit(r, lambda x: x in (0.25, 10.00)), "in 两端")
    yield (f"{c} IN (0.50, 1.25, 5.00)",
           lambda r: hit(r, lambda x: x in (0.50, 1.25, 5.00)), "in 三选")
    yield (f"{c} IN (99.00, 98.00)", lambda r: hit(r, lambda x: x in (99.00, 98.00)),
           "in 全 miss")
    yield (f"{c} NOT IN (0.25)", lambda r: hit(r, lambda x: x != 0.25), "not in 0.25")
    yield (f"{c} NOT IN (0.25, 0.50)", lambda r: hit(r, lambda x: x not in (0.25, 0.50)),
           "not in 对")
    for v in uniq:
        vv = lit(v)
        yield (f"{c} < {vv}", lambda r, v=v: hit(r, lambda x: x < v), f"lt {vv}")
        yield (f"{c} <= {vv}", lambda r, v=v: hit(r, lambda x: x <= v), f"le {vv}")
        yield (f"{c} > {vv}", lambda r, v=v: hit(r, lambda x: x > v), f"gt {vv}")
        yield (f"{c} >= {vv}", lambda r, v=v: hit(r, lambda x: x >= v), f"ge {vv}")
    yield (f"{c} < 0.10", lambda r: hit(r, lambda x: x < 0.10), "lt miss 0.10")
    yield (f"{c} >= 99.00", lambda r: hit(r, lambda x: x >= 99.00), "ge miss 99.00")
    for lo, hi in ((0.25, 1.25), (0.50, 2.50), (1.25, 5.00), (2.50, 10.00)):
        yield (f"{c} BETWEEN {lit(lo)} AND {lit(hi)}",
               lambda r, lo=lo, hi=hi: hit(r, lambda x: lo <= x <= hi),
               f"between {lit(lo)}..{lit(hi)}")
        yield (f"{c} NOT BETWEEN {lit(lo)} AND {lit(hi)}",
               lambda r, lo=lo, hi=hi: hit(r, lambda x: not (lo <= x <= hi)),
               f"not between {lit(lo)}..{lit(hi)}")
        yield (f"{c} >= {lit(lo)} AND {c} <= {lit(hi)}",
               lambda r, lo=lo, hi=hi: hit(r, lambda x: lo <= x <= hi),
               f"and 区间 {lit(lo)}..{lit(hi)}")
    yield (f"{c} BETWEEN 0.10 AND 99.00",
           lambda r: hit(r, lambda x: 0.10 <= x <= 99.00), "between 全域")
    yield (f"{c} BETWEEN 2.00 AND 1.00", lambda r: False, "between 矛盾区间恒空集")
    yield (f"{c} = 0.25 OR {c} = 10.00",
           lambda r: hit(r, lambda x: x in (0.25, 10.00)), "or 析取两端")
    yield (f"{c} = 0.50 OR {c} = 1.25 OR {c} = 2.50",
           lambda r: hit(r, lambda x: x in (0.50, 1.25, 2.50)), "or 三支")
    yield (f"{c} IS NULL", lambda r: r[1] is None, "is null（构造 NULL 行）")
    yield (f"{c} IS NOT NULL", lambda r: r[1] is not None, "is not null")
    yield (None, lambda r: True, "no where 全表投影")


def pred_stream_timestamp(spec: TableSpec) -> Iterator[Predicate]:
    """timestamp 族谓词流（plan66 S10）：时间列仅入 WHERE，投影 id。

    ISO 定长串字典序 = 时序（等值/范围/区间均可用串比较求值）；
    字面量带引号（storage 渲染空格格式，BATCH 探针实锤）。
    """
    c = "f1"
    uniq = _nonnull([r[1] for r in spec.rows])

    def hit(r, f):
        return r[1] is not None and f(r[1])

    for v in uniq:
        yield (f"{c} = '{v}'", lambda r, v=v: hit(r, lambda x: x == v), f"eq {v}")
    for m in ("1900-01-01 00:00:00", "2199-12-31 23:59:59"):
        yield (f"{c} = '{m}'", lambda r, m=m: hit(r, lambda x: x == m), f"eq miss {m}")
    for v in uniq:
        yield (f"{c} <> '{v}'", lambda r, v=v: hit(r, lambda x: x != v), f"ne {v}")
    yield (f"{c} <> '1900-01-01 00:00:00'",
           lambda r: hit(r, lambda x: x != "1900-01-01 00:00:00"), "ne miss 1900")
    yield (f"{c} IN ('1996-02-28 00:00:00', '2262-04-11 23:47:16')",
           lambda r: hit(r, lambda x: x in ("1996-02-28 00:00:00", "2262-04-11 23:47:16")),
           "in 重复值+远期")
    yield (f"{c} NOT IN ('1970-01-01 00:00:00')",
           lambda r: hit(r, lambda x: x != "1970-01-01 00:00:00"), "not in 纪元")
    for v in uniq:
        yield (f"{c} < '{v}'", lambda r, v=v: hit(r, lambda x: x < v), f"lt {v}")
        yield (f"{c} <= '{v}'", lambda r, v=v: hit(r, lambda x: x <= v), f"le {v}")
        yield (f"{c} > '{v}'", lambda r, v=v: hit(r, lambda x: x > v), f"gt {v}")
        yield (f"{c} >= '{v}'", lambda r, v=v: hit(r, lambda x: x >= v), f"ge {v}")
    yield (f"{c} < '1900-01-01 00:00:00'",
           lambda r: hit(r, lambda x: x < "1900-01-01 00:00:00"), "lt miss 1900")
    yield (f"{c} >= '2199-12-31 23:59:59'",
           lambda r: hit(r, lambda x: x >= "2199-12-31 23:59:59"), "ge miss 2199")
    for lo, hi in (
        ("1970-01-01 00:00:00", "1996-02-29 00:00:00"),
        ("1996-02-28 00:00:00", "1996-02-28 23:59:59"),
        ("1996-02-29 00:00:00", "1997-03-01 00:00:00"),
        ("1996-02-28 00:00:00", "2262-04-11 23:47:16"),
    ):
        yield (f"{c} BETWEEN '{lo}' AND '{hi}'",
               lambda r, lo=lo, hi=hi: hit(r, lambda x: lo <= x <= hi),
               f"between {lo}..{hi}")
        yield (f"{c} NOT BETWEEN '{lo}' AND '{hi}'",
               lambda r, lo=lo, hi=hi: hit(r, lambda x: not (lo <= x <= hi)),
               f"not between {lo}..{hi}")
        yield (f"{c} >= '{lo}' AND {c} <= '{hi}'",
               lambda r, lo=lo, hi=hi: hit(r, lambda x: lo <= x <= hi),
               f"and 区间 {lo}..{hi}")
    yield (f"{c} BETWEEN '1970-01-01 00:00:00' AND '2262-04-11 23:47:16'",
           lambda r: hit(r, lambda x: "1970-01-01 00:00:00" <= x <= "2262-04-11 23:47:16"),
           "between 全域")
    yield (f"{c} BETWEEN '2000-01-01 00:00:00' AND '1990-01-01 00:00:00'",
           lambda r: False, "between 矛盾区间恒空集")
    yield (f"{c} = '1996-02-28 00:00:00' OR {c} = '1970-01-01 00:00:00'",
           lambda r: hit(r, lambda x: x in ("1996-02-28 00:00:00", "1970-01-01 00:00:00")),
           "or 析取重复值+纪元")
    yield (f"{c} IS NULL", lambda r: r[1] is None, "is null（构造 NULL 行）")
    yield (f"{c} IS NOT NULL", lambda r: r[1] is not None, "is not null")
    yield (None, lambda r: True, "no where 全表投影")


def pred_stream_float(spec: TableSpec) -> Iterator[Predicate]:
    c = spec.cols[0]
    uniq = _nonnull([r[0] for r in spec.rows])
    for v in uniq:
        yield (f"{c} = {float_lit(v)}", lambda r, v=v: r[0] is not None and r[0] == v, f"eq {v}")
    for m in (3.75, -1000.5, 1e9):
        yield (f"{c} = {float_lit(m)}", lambda r, m=m: r[0] is not None and r[0] == m, f"eq miss {m}")
    for v in uniq[:2]:
        yield (f"{c} <> {float_lit(v)}", lambda r, v=v: r[0] is not None and r[0] != v, f"ne {v}")
    for b in (0.0, 1.0, 2.25):
        yield (f"{c} < {float_lit(b)}", lambda r, b=b: r[0] is not None and r[0] < b, f"lt {b}")
        yield (f"{c} >= {float_lit(b)}", lambda r, b=b: r[0] is not None and r[0] >= b, f"ge {b}")
        yield (f"{c} <= {float_lit(b)}", lambda r, b=b: r[0] is not None and r[0] <= b, f"le {b}")
        yield (f"{c} > {float_lit(b)}", lambda r, b=b: r[0] is not None and r[0] > b, f"gt {b}")
    for a, b in ((0.0, 1.0), (-1.0, 0.0), (0.0, 101.5), (2.0, 3.0), (-5.0, 0.0), (64.0, 101.5)):
        yield (f"{c} BETWEEN {float_lit(a)} AND {float_lit(b)}",
               lambda r, a=a, b=b: r[0] is not None and a <= r[0] <= b, f"between {a}..{b}")
    for i in range(min(4, len(uniq) - 1)):
        a, b = uniq[i], uniq[-1 - i]
        yield (f"{c} IN ({float_lit(a)}, {float_lit(b)})",
               lambda r, a=a, b=b: r[0] is not None and r[0] in (a, b), f"in ({a},{b})")
    for m in (0.125, -64.5):
        yield (f"{c} = {float_lit(m)}", lambda r, m=m: r[0] is not None and r[0] == m, f"eq miss {m}")
    if len(uniq) >= 3:
        picks = (uniq[0], uniq[1], uniq[-1])
        yield (f"{c} IN ({', '.join(float_lit(p) for p in picks)})",
               lambda r, p=picks: r[0] in p, "in 三选")
        yield (f"{c} = {float_lit(picks[0])} OR {c} = {float_lit(picks[1])}"
               f" OR {c} = {float_lit(picks[2])}",
               lambda r, p=picks: r[0] in p, "or 三支析取")
    yield (f"{c} NOT BETWEEN {float_lit(-2.25)} AND {float_lit(2.25)}",
           lambda r: r[0] is not None and not (-2.25 <= r[0] <= 2.25), "not between")
    yield (f"{c} BETWEEN {float_lit(-0.5)} AND {float_lit(0.0)}",
           lambda r: r[0] is not None and -0.5 <= r[0] <= 0.0, "between 负零窗口")
    yield (f"{c} NOT IN ({float_lit(uniq[0])})",
           lambda r, a=uniq[0]: r[0] is not None and r[0] != a, "not in")
    yield (f"{c} >= {float_lit(uniq[0])} AND {c} <= {float_lit(uniq[-1])}",
           lambda r, a=uniq[0], b=uniq[-1]: r[0] is not None and a <= r[0] <= b, "and 区间合取")
    yield (f"{c} = {float_lit(uniq[0])} OR {c} = {float_lit(uniq[-1])}",
           lambda r, a=uniq[0], b=uniq[-1]: r[0] in (a, b), "or 析取")
    yield (f"{c} IS NULL", lambda r: r[0] is None, "is null（构造 NULL 行）")
    yield (f"{c} IS NOT NULL", lambda r: r[0] is not None, "is not null")
    yield (None, lambda r: True, "no where 全表投影")


def pred_stream_float_src(spec: TableSpec) -> Iterator[Predicate]:
    """源浮点表：仅允许「空集 / 仅 0.0 命中」谓词（其余行非二元精确）。"""
    c = spec.cols[0]
    yield (f"{c} = 0.0", lambda r: r[0] is not None and r[0] == 0.0, "eq 0.0（唯一二元精确行）")
    yield (f"{c} = 3.75", lambda r: r[0] is not None and r[0] == 3.75, "eq miss（空集）")
    yield (f"{c} = -1000.5", lambda r: r[0] is not None and r[0] == -1000.5, "eq miss（空集）")
    yield (f"{c} = 0.0 OR {c} = 3.75",
           lambda r: r[0] is not None and r[0] in (0.0, 3.75), "or 仅 0.0 命中")


# ═══════════════════════════════════════════════════════════════════════════
# 求值 + 二元精确守卫 + 双形态
# ═══════════════════════════════════════════════════════════════════════════


def select_rows(spec: TableSpec, match: Matcher) -> Optional[list[Row]]:
    """谓词求值；float 族做二元精确守卫（任一命中行不可断言 → None 丢弃该谓词）。"""
    hit_idx = [i for i, r in enumerate(spec.rows) if match(r)]
    if any(t == "float" for t in spec.types):
        lits = spec.literal_rows()
        for i in hit_idx:
            for v, lit in zip(spec.rows[i], lits[i]):
                if v is None:
                    continue
                if not dyadic_stable(v, lit):
                    return None
    return [spec.rows[i] for i in hit_idx]


def render_lines(spec: TableSpec, rows: list[Row], proj_idx: list[int]) -> list[str]:
    return [
        " ".join(render_value(r[i], spec.types[i]) for i in proj_idx) for r in rows
    ]


CANDIDATE_SHAPES = ("expr", "cte", "derived", "distinct")


def available_shapes(spec: TableSpec, proj_cols: list[str], lines: list[str]) -> list[str]:
    shapes = []
    col_types = [spec.types[spec.cols.index(c)] for c in proj_cols]
    if all(t in ("int", "float") for t in col_types):
        shapes.append("expr")
    shapes.extend(["cte", "derived"])
    if len(set(lines)) == len(lines):  # DISTINCT 仅在结果无重复行时保持多重集
        shapes.append("distinct")
    return shapes


def shape_sql(shape: str, spec: TableSpec, proj_cols: list[str], where: Optional[str]) -> str:
    t = spec.name
    collist = ", ".join(proj_cols)
    outer_where = f" WHERE {where}" if where else ""
    if shape == "expr":
        cols = ", ".join(f"{c} + 0 AS {c}" for c in proj_cols)
        return f"SELECT {cols} FROM {t}{outer_where}"
    if shape == "cte":
        return f"WITH g AS (SELECT * FROM {t}) SELECT {collist} FROM g{outer_where}"
    if shape == "derived":
        return f"SELECT {collist} FROM (SELECT * FROM {t}) AS sub{outer_where}"
    if shape == "distinct":
        return f"SELECT DISTINCT {collist} FROM {t}{outer_where}"
    raise ValueError(f"unknown shape {shape}")


def a_sql(spec: TableSpec, proj_cols: list[str], where: Optional[str]) -> str:
    collist = ", ".join(proj_cols)
    return f"SELECT {collist} FROM {spec.name}" + (f" WHERE {where}" if where else "")


# ═══════════════════════════════════════════════════════════════════════════
# 族装配
# ═══════════════════════════════════════════════════════════════════════════


@dataclass
class Pair:
    idx: int
    table: str
    where: Optional[str]
    note: str
    proj_cols: list[str]
    type_str: str
    lines: list[str]
    shape: str
    a_sql: str
    b_sql: str
    check_cells: bool = True  # text 值可含空格，列数核对仅对非 text 投影


def assemble(
    fam: str,
    specs: list[TableSpec],
    stream_fns: list[Callable[[TableSpec], Iterator[Predicate]]],
    target: int,
    stats: dict,
) -> list[Pair]:
    streams = [(s, iter(fn(s))) for s, fn in zip(specs, stream_fns)]
    pairs: list[Pair] = []
    exhausted = [False] * len(streams)
    while len(pairs) < target:
        progressed = False
        for k, (spec, it) in enumerate(streams):
            if len(pairs) >= target:
                break
            if exhausted[k]:
                continue
            for where, match, note in it:
                progressed = True
                hit = select_rows(spec, match)
                if hit is None:
                    stats["guard_skipped"] = stats.get("guard_skipped", 0) + 1
                    continue
                # 投影：全表两列场景交替单列/双列（A 侧仍为裸投影）
                if len(spec.cols) > 1 and len(pairs) % 2 == 1:
                    proj = [spec.cols[1]]
                else:
                    proj = list(spec.cols)
                proj_idx = [spec.cols.index(c) for c in proj]
                lines = render_lines(spec, hit, proj_idx)
                type_str = "".join(
                    {"int": "I", "text": "T", "date": "T", "float": "R", "bool": "I",
                     "decimal": "R", "timestamp": "T"}[spec.types[i]] for i in proj_idx
                )
                shapes = available_shapes(spec, proj, lines)
                shape = shapes[len(pairs) % len(shapes)]
                pair = Pair(
                    idx=len(pairs) + 1,
                    table=spec.name,
                    where=where,
                    note=note,
                    proj_cols=proj,
                    type_str=type_str,
                    lines=lines,
                    shape=shape,
                    a_sql=a_sql(spec, proj, where),
                    b_sql=shape_sql(shape, spec, proj, where),
                    check_cells=all(spec.types[i] != "text" for i in proj_idx),
                )
                pairs.append(pair)
                break
            else:
                exhausted[k] = True
        if not progressed:
            break
    return pairs


# ═══════════════════════════════════════════════════════════════════════════
# SLT 落盘
# ═══════════════════════════════════════════════════════════════════════════


FAMILY_META = {
    "int": {
        "file": "diff_int.slt",
        "title": "int 族（INT2/INT4/INT8）",
        "sources": "corpus/pg-regress-slt-norm/00_test_setup.slt",
        "notes": "源行 + 构造 NULL 行（三值逻辑覆盖）",
    },
    "text": {
        "file": "diff_text.slt",
        "title": "text 族（TEXT/VARCHAR/构造字符串域）",
        "sources": "corpus/pg-regress-slt-norm/00_test_setup.slt",
        "notes": "源行 + 构造 NULL 行；VARCHAR 尾空格源行剔除；DIFF_TEXT_TBL 为构造表；范围类恢复（S10 2026-10-23：Str* 字典序 + ASCII 门守卫——非 ASCII 行域不生成范围谓词，collation 歧义宁缺毋滥；retire_when 引擎引入 collation）",
    },
    "date": {
        "file": "diff_date.slt",
        "title": "date 族（DATE_TBL + DIFF_DATE_BOUNDARY）",
        "sources": "corpus/pg-regress-slt-norm/date.slt；DIFF_DATE_BOUNDARY 为构造表",
        "notes": "源行 + 构造 NULL 行；BC 行与无效历法日期 '1997-02-29' 剔除（BATCH-104 §二）；等值类恢复（§一 折叠修复 + §一·B DF 值槽修复）；范围类恢复（S9 2026-10-22：FilterOp Str* 字符串范围变体字典序承载，retire_when 兑现，见 BATCH-104 §一）；构造边界表覆盖负日序/纪元零点/闰世纪/重复值/远期",
    },
    "bool": {
        "file": "diff_bool.slt",
        "title": "bool 族（BOOLTBL1/BOOLTBL2）",
        "sources": "corpus/pg-regress-slt-norm/boolean.slt",
        "notes": "源行 + 构造 NULL 行（三值逻辑覆盖）；渲染口径 1/0（runner SQLite 布尔语义）；字面量统一 TRUE/FALSE 形态",
    },
    "float": {
        "file": "diff_float.slt",
        "title": "float 族（二元精确值域）",
        "sources": "corpus/pg-regress-slt-norm/00_test_setup.slt（FLOAT8_TBL）; corpus/pg-regress-slt-norm/float4.slt（FLOAT4_TBL）",
        "notes": "源表仅 0.0 行可断言；float4 溢出字面量行剔除（'10e70' 静默存 0.0，BATCH-104 §三）；DIFF_DYADIC8/4 为构造的二元精确表（k/2^m，spec §1.4 例外三）；构造 NULL 行",
    },
    "decimal": {
        "file": "diff_decimal.slt",
        "title": "decimal 族（DECIMAL(10,2) 两位小数二元精确域）",
        "sources": "构造表 DIFF_DEC（0.25/0.50/1.25/2.50/5.00/10.00 + 重复 0.25 + NULL）",
        "notes": "构造行；值域 f64 二元精确、字面量两位小数与 scale 对齐（S10 探针实锤 A/B 渲染同为 '0.25' 形态）；末行 NULL 为构造行",
    },
    "timestamp": {
        "file": "diff_timestamp.slt",
        "title": "timestamp 族（时间过滤域，时间列仅入 WHERE）",
        "sources": "构造表 DIFF_TS（纪元零点/同日不同时刻/闰日/重复值/远期 2262 边界 + NULL）",
        "notes": "构造行；时间列不投影（渲染面 A 空格 vs B 'T' 分叉，S10 探针实锤——投影 id 整数对拍）；ISO 定长串字典序 = 时序；末行 NULL 为构造行",
    },
}


def emit_file(fam: str, pairs: list[Pair], specs: list[TableSpec]) -> str:
    meta = FAMILY_META[fam]
    out: list[str] = []
    out.append(f"# ---")
    out.append(f"# id: pks-native/differential/{fam}")
    out.append(f"# anchors:")
    out.append(f"#   - plan66 S1（A1 双通道差分轨道）")
    out.append(f"#   - tests/dualpath_route_pin_tests.rs（路由 pin 复验）")
    out.append(f"# retire_when: router 仲裁（is_complex_statement / translate_statement_to_dsqp）")
    out.append(f"#   语义变更、或源语料行域变更时，重跑生成器并复核 pin；BATCH-104 的行域/谓词类")
    out.append(f"#   裁剪项随修复恢复（docs/audit/BATCH-104.md）")
    out.append(f"# notes: 生成产物，勿手改——再生成：py scripts/slt_dualpath_gen.py")
    out.append(f"# ---")
    out.append(f"# oracle: 行数据 = 源语料（PG upstream 保真转换）；期望值 = 谓词在行域上的")
    out.append(f"#   三值逻辑求值（变换推导，spec §4.4；不跑引擎取输出）。每对 = A 记录（裸投影")
    out.append(f"#   → DSQP 快路径）+ B 记录（CTE/派生表/DISTINCT/表达式别名 → DataFusion 兜底），")
    out.append(f"#   两侧共享同一期望块：双通道必须同时命中外部真值，任一侧漂移即 red。")
    out.append(f"# route pin: 每条 query 前 `# route:` 行声明预期路由；记录级复验见 anchors。")
    out.append(f"# 族：{meta['title']}（{len(pairs)} 对）")
    out.append(f"# 来源：{meta['sources']}")
    out.append(f"# 行域：{meta['notes']}")
    out.append(f"# 生成器：scripts/slt_dualpath_gen.py {GEN_VERSION}")
    out.append("")

    for spec in specs:
        out.append("statement ok")
        out.append(spec.create_sql)
        out.append("")
        lits = spec.literal_rows()
        vals = ", ".join(
            "(" + ", ".join(lits[i]) + ")" for i in range(len(spec.rows))
        )
        out.append("statement ok")
        out.append(f"INSERT INTO {spec.name} VALUES {vals}")
        out.append("")

    for p in pairs:
        expected = "\n".join(p.lines)
        out.append(f"# pair {fam}-{p.idx:03d} table={p.table} pred={p.note} oracle=变换推导")
        out.append(f"# route: a=dsqp")
        out.append(f"query {p.type_str} rowsort")
        out.append(p.a_sql)
        out.append("----")
        if expected:
            out.append(expected)
        out.append("")
        out.append(f"# route: b=df shape={p.shape}")
        out.append(f"query {p.type_str} rowsort")
        out.append(p.b_sql)
        out.append("----")
        if expected:
            out.append(expected)
        out.append("")
    return "\n".join(out).rstrip("\n") + "\n"


# ═══════════════════════════════════════════════════════════════════════════
# 自检（无需引擎：格式/计数/路由 pin 注释/两侧块一致）
# ═══════════════════════════════════════════════════════════════════════════


def validate(text: str, fam: str, target: int, pairs: list[Pair]) -> list[str]:
    errs: list[str] = []
    lines = text.split("\n")
    queries = 0
    seen_route: Optional[str] = None
    records: list[tuple[str, str, list[str]]] = []  # (route, sql, expected_block)
    i = 0
    while i < len(lines):
        s = lines[i].strip()
        if s.startswith("# route:"):
            seen_route = s.split(":", 1)[1].strip()
        elif s.startswith("query "):
            head = s.split()
            if len(head) < 3:
                errs.append(f"query 缺类型串/排序: {s}")
            elif head[1][0] not in "TIR":
                errs.append(f"类型串非法: {s}")
            sql_line = lines[i + 1].strip()
            if not sql_line.startswith(("SELECT ", "WITH ")):
                errs.append(f"非 SELECT/WITH 记录: {sql_line[:50]}")
            if any(k in sql_line.upper() for k in (" JOIN ", " GROUP BY ", " HAVING ", " UNION ")):
                errs.append(f"差分面出现无关语句形态: {sql_line[:60]}")
            if seen_route is None:
                errs.append(f"query 前缺 route pin 注释: {sql_line[:60]}")
            block: list[str] = []
            j = i + 2
            if j < len(lines) and lines[j].strip() == "----":
                j += 1
                while (
                    j < len(lines)
                    and lines[j].strip()
                    and not lines[j].startswith(("#", "query", "statement"))
                ):
                    block.append(lines[j])
                    j += 1
            records.append((seen_route or "", sql_line, block))
            queries += 1
            seen_route = None
            i = j
            continue
        i += 1
    if queries != target * 2:
        errs.append(f"query 记录数 {queries} ≠ {target * 2}（{target} 对）")
    if len(records) % 2 != 0:
        errs.append("记录数非偶数（A/B 必须成对）")
    for k in range(0, len(records) - 1, 2):
        ra, sa, ba = records[k]
        rb, sb, bb = records[k + 1]
        if not ra.startswith("a=dsqp"):
            errs.append(f"第 {k // 2 + 1} 对 A 记录 route 非 dsqp: {ra}")
        if not rb.startswith("b=df"):
            errs.append(f"第 {k // 2 + 1} 对 B 记录 route 非 df: {rb}")
        if ba != bb:
            errs.append(f"第 {k // 2 + 1} 对 A/B 期望块不一致: {sa[:40]} vs {sb[:40]}")
        if sa == sb:
            errs.append(f"第 {k // 2 + 1} 对 A/B SQL 相同（差分退化）")
    if len(pairs) != target:
        errs.append(f"对数 {len(pairs)} ≠ {target}")
    for p in pairs:
        if len(p.type_str) != len(p.proj_cols):
            errs.append(f"pair {p.idx}: 类型串长度 ≠ 投影列数")
        if p.shape not in CANDIDATE_SHAPES:
            errs.append(f"pair {p.idx}: 未知 B 形态 {p.shape}")
        if p.shape == "distinct" and len(set(p.lines)) != len(p.lines):
            errs.append(f"pair {p.idx}: DISTINCT 形态与重复行冲突")
        if not p.a_sql.startswith("SELECT ") or not p.proj_cols:
            errs.append(f"pair {p.idx}: A 侧非裸投影形态")
        ncols = len(p.proj_cols)
        if p.check_cells:
            for ln in p.lines:
                if len(ln.split(" ")) != ncols:
                    errs.append(f"pair {p.idx}: 期望行列数 ≠ 投影列数: {ln!r}")
                    break
    return errs


# ═══════════════════════════════════════════════════════════════════════════
# 规则函数级单测（plan66 风险 4：生成器自带单测；--selftest 或生成前自动跑）
# ═══════════════════════════════════════════════════════════════════════════


def selftest() -> None:
    # 1. 二元精确守卫：字面量与存储值严格相等且分母为 2 的幂
    assert dyadic_stable(0.0, "0.0")
    assert dyadic_stable(0.5, "0.5")
    assert dyadic_stable(-2.25, "-2.25")
    assert dyadic_stable(101.5, "101.5")
    assert dyadic_stable(64.0, "64.0")
    assert not dyadic_stable(-34.84, "-34.84")  # 分母含 5
    assert not dyadic_stable(1004.3, "1004.30")
    assert not dyadic_stable(float("1.2345678901234e+20"), "1.2345678901234e+20")

    # 2. 期望值渲染：整值去 .0、浮点最短往返、NULL 大写
    assert render_float(0.0) == "0"
    assert render_float(64.0) == "64"
    assert render_float(0.5) == "0.5"
    assert render_float(-2.25) == "-2.25"
    assert render_float(-0.0) == "0"
    assert render_value(None, "int") == "NULL"
    assert render_value(-32767, "int") == "-32767"

    # 3. LIKE → regex（% 任意串、_ 单字符、其余转义）
    assert _sql_like_to_regex("a%").fullmatch("alpha")
    assert not _sql_like_to_regex("a%").fullmatch("beta")
    assert _sql_like_to_regex("%de%").fullmatch("delta")
    assert _sql_like_to_regex("_oh!").fullmatch("doh!")
    assert not _sql_like_to_regex("d%").fullmatch("Alpha")

    # 4. 三值逻辑：NULL 行不命中值谓词，仅 IS NULL / IS NOT NULL 区分
    int_spec = TableSpec(
        "ST_INT", ["f1"], ["int"], "CREATE TABLE ST_INT(f1 int4)",
        [(-5,), (0,), (7,), (None,)], "selftest",
    )
    stream = list(pred_stream_int(int_spec))
    eq0 = next(p for p in stream if p[0] == "f1 = 0")[1]
    assert [r for r in int_spec.rows if eq0(r)] == [(0,)]
    isnull = next(p for p in stream if p[0] == "f1 IS NULL")[1]
    assert [r for r in int_spec.rows if isnull(r)] == [(None,)]
    notin = next(p for p in stream if p[0].startswith("f1 NOT IN"))[1]
    assert all(r[0] is not None for r in int_spec.rows if notin(r))  # NULL 排除

    # 5. 投影渲染：INT8 单列投影只出单列（防 A/B 块列数错位回归）
    i8_spec = TableSpec(
        "ST_I8", ["q1", "q2"], ["int", "int"], "CREATE TABLE ST_I8(q1 int8, q2 int8)",
        [(123, 456), (123, 4567890123456789), (None, None)], "selftest",
    )
    hit = select_rows(i8_spec, lambda r: r[0] == 123)
    assert hit == [(123, 456), (123, 4567890123456789)]
    assert render_lines(i8_spec, hit, [1]) == ["456", "4567890123456789"]
    assert render_lines(i8_spec, hit, [0, 1]) == ["123 456", "123 4567890123456789"]

    # 6. 浮点守卫：命中非二元精确行 → 整对丢弃（select_rows 返回 None）
    f_spec = TableSpec(
        "ST_F", ["f1"], ["float"], "CREATE TABLE ST_F(f1 float8)",
        [(0.0,), (-34.84,), (None,)], "selftest",
        row_literals=[["0.0"], ["-34.84"], ["NULL"]],
    )
    assert select_rows(f_spec, lambda r: True) is None  # 选中 -34.84 → 守卫拒绝
    assert select_rows(f_spec, lambda r: r[0] == 0.0) == [(0.0,)]
    assert select_rows(f_spec, lambda r: r[0] is None) == [(None,)]

    # 7. 日期 ISO 字典序 = 时序（同格式定长串）
    assert "1996-02-29" < "1997-01-01"
    assert "1997-03-01" > "1997-02-28"
    assert "2039-12-31" < "2040-04-10"

    # 8. 目标列类型有限性守卫（BATCH-104 §三：溢出/下溢归零字面量不入行域）
    assert not column_finite("10e70", "float4")
    assert not column_finite("-10e70", "float4")
    assert not column_finite("1e400", "float8")
    assert column_finite("1004.3", "float4")
    assert column_finite("1.2345678901234e+200", "float8")
    assert column_finite("0.0", "float4")

    # 9. date 谓词流（BATCH-104 §一 二修，2026-10-21）：等值类已恢复（表名
    #    折叠修复后 DSQP 字符串等值正确）；范围类暂裁（FilterOp f64 单态无
    #    字符串字典序承载，降级 Between(NaN,NaN) 永假）
    d_spec = TableSpec(
        "ST_D", ["f1"], ["date"], "CREATE TABLE ST_D(f1 date)",
        [("1996-02-28",), ("1996-02-29",), ("1997-03-01",), ("2000-04-01",),
         ("1970-01-01",), ("1970-01-01",), ("2100-02-28",), ("2262-04-11",), (None,)],
        "selftest",
    )
    d_wheres = [w for (w, _m, _n) in pred_stream_date(d_spec) if w]
    assert any(" = '" in w for w in d_wheres), d_wheres   # 等值恢复
    assert any(" IN (" in w for w in d_wheres), d_wheres  # IN 恢复
    assert any(" OR f1 = '" in w or w.startswith("f1 = '") and " OR " in w for w in d_wheres), d_wheres
    # 范围类恢复（plan66 S9：FilterOp Str* 字符串范围变体落地）
    assert any("BETWEEN" in w for w in d_wheres), d_wheres
    assert any(" < '" in w for w in d_wheres) and any(" > '" in w for w in d_wheres), d_wheres
    assert any(" AND f1 <=" in w for w in d_wheres), d_wheres  # AND 区间类（>=lo AND <=hi）
    assert any(w.startswith("f1 <> '") for w in d_wheres)
    assert any("IS NULL" in w for w in d_wheres)
    # 流长门（BATCH-104 §一·B 扩面；S9 范围类再扩）：小样 9 行（8 唯一日期 +
    # NULL）≥70 条唯一 WHERE；实表 15/10 唯一值分别产更多，两表轮转 ≥75 对。
    assert len(set(d_wheres)) >= 70, f"date 流长不足: {len(set(d_wheres))}"

    # 10. text 谓词流范围类恢复（plan66 S10）：ASCII 域生成 lt/le/gt/ge/
    #     BETWEEN/AND 区间；非 ASCII 域整类不生成（collation 歧义守卫）。
    t_spec = TableSpec(
        "ST_T", ["f1"], ["text"], "CREATE TABLE ST_T(f1 text)",
        [("alpha",), ("beta",), ("gamma",), ("delta",), (None,)], "selftest",
    )
    t_wheres = [w for (w, _m, _n) in pred_stream_text(t_spec) if w]
    assert any("BETWEEN" in w for w in t_wheres), t_wheres
    assert any(" < '" in w for w in t_wheres), t_wheres
    assert any(" >= '" in w and " AND f1 <= '" in w for w in t_wheres), t_wheres
    # 非 ASCII 域：范围类不出现（ASCII 门）
    na_spec = TableSpec(
        "ST_NA", ["f1"], ["text"], "CREATE TABLE ST_NA(f1 text)",
        [("甲",), ("乙",), (None,)], "selftest",
    )
    na_wheres = [w for (w, _m, _n) in pred_stream_text(na_spec) if w]
    assert not any((" < '" in w or " <= '" in w or " > '" in w or " >= '" in w
                   or "BETWEEN" in w) for w in na_wheres), na_wheres
    assert _ascii_domain(["alpha", None, "beta"]) and not _ascii_domain(["甲", None])


# ═══════════════════════════════════════════════════════════════════════════
# main
# ═══════════════════════════════════════════════════════════════════════════


def gen_family(fam: str, target: int) -> tuple[list[Pair], list[TableSpec], dict]:
    stats: dict = {}
    if fam == "int":
        specs = build_int_tables()
        fns = [pred_stream_int, pred_stream_int, pred_stream_int8]
    elif fam == "text":
        specs = build_text_tables()
        fns = [pred_stream_text] * len(specs)
    elif fam == "date":
        specs = build_date_tables()
        fns = [pred_stream_date] * len(specs)
    elif fam == "bool":
        specs = build_bool_tables()
        fns = [pred_stream_bool] * len(specs)
    elif fam == "float":
        specs = build_float_tables()
        fns = [pred_stream_float_src, pred_stream_float_src, pred_stream_float, pred_stream_float]
    elif fam == "decimal":
        specs = build_decimal_tables()
        fns = [pred_stream_decimal] * len(specs)
    elif fam == "timestamp":
        specs = build_timestamp_tables()
        fns = [pred_stream_timestamp] * len(specs)
    else:
        raise ValueError(fam)
    pairs = assemble(fam, specs, fns, target, stats)
    return pairs, specs, stats


def main() -> int:
    ap = argparse.ArgumentParser(description="plan66 S1 双通道差分语料生成器")
    ap.add_argument("--dry-run", action="store_true", help="只打印计数，不落盘")
    ap.add_argument("--selftest", action="store_true", help="只跑规则函数级单测")
    ap.add_argument("--target", type=int, default=PAIRS_PER_FAMILY, help="每族对数")
    args = ap.parse_args()

    try:
        selftest()
    except AssertionError:
        import traceback

        print("[dualpath] SELFTEST FAIL（生成器规则函数级单测不通过，拒绝生成）")
        traceback.print_exc()
        return 2
    print("[dualpath] selftest OK")
    if args.selftest:
        return 0

    all_ok = True
    total = 0
    outputs: dict[str, str] = {}
    # 七族（S7 bool / S10 decimal+timestamp 扩面）。目标按族可配：bool 语义域
    # 仅 {TRUE,FALSE,NULL} 三值，30 个谓词形态类已穷尽（等值/不等/IS 族/IN 族/
    # 复合/矛盾/三值面），每表 30 对两表轮转 = 60 对——不注水凑 75。
    # decimal(65)/timestamp(61) 单表夹具谓词流长度即形态类总数（全类已覆盖：
    # eq/ne/in/nin/lt/le/gt/ge/between/nbetween/and 区间/or/is-null/no-where），
    # target 按流长配——同谓词配不同 B 形态已由 assemble 内 shape 轮转覆盖，
    # 不注水重复对（S10 实测流耗尽后按实际配额）。
    family_targets = {"int": args.target, "text": args.target, "date": args.target,
                      "bool": min(args.target, 30), "float": args.target,
                      "decimal": min(args.target, 65), "timestamp": min(args.target, 61)}

    for fam in ("int", "text", "date", "bool", "float", "decimal", "timestamp"):
        tgt = family_targets[fam]
        pairs, specs, stats = gen_family(fam, tgt)
        text = emit_file(fam, pairs, specs)
        errs = validate(text, fam, tgt, pairs)
        total += len(pairs)
        print(
            f"[dualpath] {fam:5s}: {len(pairs):3d} 对（目标 {tgt}）"
            f" 守卫跳过={stats.get('guard_skipped', 0)} 自检错误={len(errs)}"
        )
        for e in errs:
            print(f"  ERROR {e}")
            all_ok = False
        if len(pairs) != tgt:
            print(f"  WARN 对数 {len(pairs)} != 目标 {tgt}（模板流耗尽）")
            all_ok = False
        outputs[fam] = text
    print(f"[dualpath] 总计 {total} 对")
    if total != sum(family_targets.values()):
        all_ok = False

    if args.dry_run:
        return 0 if all_ok else 1
    if not all_ok:
        print("[dualpath] 自检失败，拒绝落盘（spec §4.4 要素 1）")
        return 1
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    for fam, text in outputs.items():
        path = OUT_DIR / FAMILY_META[fam]["file"]
        path.write_text(text, encoding="utf-8", newline="\n")
        print(f"[dualpath] 写入 {path.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
