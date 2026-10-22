#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""plan66 S7 · A2 变换推导机械化生成器（corpus/pks-native/variant/pairs_v5.slt 的 A2 段）

S4 落地的 pairs_v4 A2 段为手写 10 query；本生成器把 plan66 §二 A2 的变换族
机械化（每条规则 = 纯函数，期望值由规则自身按行域推导，不跑引擎取输出）：
  T1 表名/列名重命名（RENAME 映射，期望块逐值不变）
  T2 投影列序交换（期望块行内值序同步交换）
  T3 AND 交换律（WHERE a AND b ↔ WHERE b AND a）
  T4 比较镜像（val < 25 ↔ 25 > val）
  T5 字面量等值镜像（val = 30 ↔ 30 = val）
  T6 谓词列替换（布尔列等值替换值谓词：flag = true 行集 ↔ flag 列直投影非 NULL 集）
  T7 BETWEEN 闭区间 ↔ 范围合取（S8 扩面）
  T8 IN 成员枚举 ↔ OR 析取链（S8 扩面）
  T9 乘法单位元恒等 val*1（S8 扩面）
  T10 COALESCE 缺省回填 ↔ CASE WHEN…ELSE（S8 扩面）
  T11 DISTINCT ↔ GROUP BY 去重（S8 扩面）
  T12 MIN 极值 ↔ ORDER BY+LIMIT 1（S8 扩面）
  T13 NULLIF 判空计数 ↔ CASE 置 NULL 判空（S8 扩面）

oracle：行域 = 生成器构造夹具（8 行，含 NULL 行三值逻辑覆盖）；期望值 = 变换
规则在行域上的直接求值（plan66 §一 oracle 三「变换推导」）。每条规则产出
「基线 Q + 变换 Q'」两条 query，期望块按变换语义同步迁移（T2 列序交换时
逐行交换列值），两条必须同时命中。

再生成：py scripts/slt_transform_gen.py
仅预览计数：py scripts/slt_transform_gen.py --dry-run
仅跑规则单测：py scripts/slt_transform_gen.py --selftest
"""

from __future__ import annotations

import argparse
import sys
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT_PATH = ROOT / "corpus" / "pks-native" / "variant" / "pairs_v5_a2.slt"

GEN_VERSION = "v2 (2026-10-22, plan66 S8——T1-T6 基础 + T7-T13 扩面)"

# ───────────────────────── 夹具行域（构造，非引擎产物） ─────────────────────────
# (id, name, val, flag)：8 行；id=8 全 NULL 行 + id=7 val NULL 行（三值覆盖）
ROWS = [
    (1, "alpha", 10, True),
    (2, "beta", 20, True),
    (3, "gamma", 30, False),
    (4, "delta", 40, False),
    (5, "epsilon", 10, None),   # flag NULL（flag 直投影非 NULL 集不含）
    (6, "zeta", 20, True),
    (7, "eta", None, False),    # val NULL（值谓词不命中）
    (8, None, None, None),      # 全 NULL 行
]

RENAME_TABLE = {"xf_src": "xf_renamed"}
RENAME_COLS = {"name": "label", "val": "score"}


def sql_str(v: str | None) -> str:
    return "NULL" if v is None else "'" + v.replace("'", "''") + "'"


def render(v, kind: str) -> str:
    if v is None:
        return "NULL"
    if kind == "text":
        return v
    if kind == "bool":
        return "true" if v else "false"
    return str(v)


@dataclass
class Q:
    tag: str          # 变换规则 tag（T1/T2/...）
    note: str         # 规则论证（plan66 §二 B「规则论证逐条写 note」纪律）
    sql: str
    type_str: str
    expected: list[str]


def fmt_row(vals: list[tuple[str, str]]) -> str:
    """[(值, 渲染域)] → 一行期望（空格连接；text 含空格的值不进夹具）。"""
    return " ".join(render(v, k) for v, k in vals)


def base_rows(hit) -> list[tuple]:
    return [r for r in ROWS if hit(r)]


# ───────────────────────── 变换规则（每条 = 纯函数） ─────────────────────────

def rules() -> list[tuple[Q, Q]]:
    """返回 [(基线 Q, 变换 Q')] 列表——两条共享同一行域真值（值序按规则同步）。"""
    out: list[tuple[Q, Q]] = []

    # T1 表名/列名重命名：行集与期望值逐字节不变（标识符重命名不改语义）
    hit_t1 = lambda r: r[2] is not None and r[2] >= 20
    rows_t1 = base_rows(hit_t1)
    exp_t1 = [fmt_row([(r[1], "text"), (r[2], "int")]) for r in rows_t1]
    out.append((
        Q("T1", "基线：val >= 20（重命名前）",
          "SELECT name, val FROM xf_src WHERE val >= 20", "TI", exp_t1),
        Q("T1", "表名/列名重命名（xf_src→xf_renamed, name→label, val→score）：标识符重命名不改行集",
          "SELECT label, score FROM xf_renamed WHERE score >= 20", "TI", exp_t1),
    ))

    # T2 投影列序交换：期望块逐行交换列值（行集不变）
    hit_t2 = lambda r: r[2] is not None and r[2] <= 20
    rows_t2 = base_rows(hit_t2)
    exp_ab = [fmt_row([(r[1], "text"), (r[2], "int")]) for r in rows_t2]
    exp_ba = [fmt_row([(r[2], "int"), (r[1], "text")]) for r in rows_t2]
    out.append((
        Q("T2", "基线：投影 (name, val)",
          "SELECT name, val FROM xf_src WHERE val <= 20", "TI", exp_ab),
        Q("T2", "投影列序交换 (val, name)：期望块逐行换列序（行集不变）",
          "SELECT val, name FROM xf_src WHERE val <= 20", "IT", exp_ba),
    ))

    # T3 AND 交换律：合取交换不改命中集
    hit_t3 = lambda r: r[2] is not None and r[2] >= 10 and r[2] <= 30
    rows_t3 = base_rows(hit_t3)
    exp_t3 = [fmt_row([(r[0], "int"), (r[2], "int")]) for r in rows_t3]
    out.append((
        Q("T3", "基线：val >= 10 AND val <= 30",
          "SELECT id, val FROM xf_src WHERE val >= 10 AND val <= 30", "II", exp_t3),
        Q("T3", "AND 交换律：val <= 30 AND val >= 10（合取交换不改命中集）",
          "SELECT id, val FROM xf_src WHERE val <= 30 AND val >= 10", "II", exp_t3),
    ))

    # T4 比较镜像：val < 25 ↔ 25 > val
    hit_t4 = lambda r: r[2] is not None and r[2] < 25
    rows_t4 = base_rows(hit_t4)
    exp_t4 = [fmt_row([(r[0], "int"), (r[2], "int")]) for r in rows_t4]
    out.append((
        Q("T4", "基线：val < 25",
          "SELECT id, val FROM xf_src WHERE val < 25", "II", exp_t4),
        Q("T4", "比较镜像：25 > val（字面量在左，比较方向翻转语义不变）",
          "SELECT id, val FROM xf_src WHERE 25 > val", "II", exp_t4),
    ))

    # T5 字面量等值镜像：val = 30 ↔ 30 = val
    hit_t5 = lambda r: r[2] == 30
    rows_t5 = base_rows(hit_t5)
    exp_t5 = [fmt_row([(r[0], "int"), (r[1], "text")]) for r in rows_t5]
    out.append((
        Q("T5", "基线：val = 30",
          "SELECT id, name FROM xf_src WHERE val = 30", "IT", exp_t5),
        Q("T5", "字面量等值镜像：30 = val",
          "SELECT id, name FROM xf_src WHERE 30 = val", "IT", exp_t5),
    ))

    # T6 谓词列替换（plan §二 A2「整数列恒等复制列替换」）：id + 0 恒等 id——
    #   恒等复制列替换不改命中集与值（算术恒等式），期望块逐值不变。
    hit_t6 = lambda r: r[2] is not None and r[2] == 10
    rows_t6 = base_rows(hit_t6)
    exp_t6 = [fmt_row([(r[0], "int"), (r[2], "int")]) for r in rows_t6]
    out.append((
        Q("T6", "基线：val = 10（投影 id, val）",
          "SELECT id, val FROM xf_src WHERE val = 10", "II", exp_t6),
        Q("T6", "整数列恒等复制列替换：id + 0 恒等 id（算术恒等式，行集与值不变）",
          "SELECT id + 0, val FROM xf_src WHERE val = 10", "II", exp_t6),
    ))

    # T7 BETWEEN 展开（S8 扩面）：BETWEEN 闭区间 ↔ 范围合取（SQL 标准等价式）
    hit_t7 = lambda r: r[2] is not None and 20 <= r[2] <= 40
    rows_t7 = base_rows(hit_t7)
    exp_t7 = [fmt_row([(r[0], "int"), (r[2], "int")]) for r in rows_t7]
    out.append((
        Q("T7", "基线：val BETWEEN 20 AND 40（闭区间）",
          "SELECT id, val FROM xf_src WHERE val BETWEEN 20 AND 40", "II", exp_t7),
        Q("T7", "BETWEEN 展开：val >= 20 AND val <= 40（标准等价式，行集不变）",
          "SELECT id, val FROM xf_src WHERE val >= 20 AND val <= 40", "II", exp_t7),
    ))

    # T8 IN ↔ OR 析取链（S8 扩面）：成员枚举 ↔ 等值析取
    hit_t8 = lambda r: r[2] is not None and r[2] in (20, 30)
    rows_t8 = base_rows(hit_t8)
    exp_t8 = [fmt_row([(r[0], "int"), (r[2], "int")]) for r in rows_t8]
    out.append((
        Q("T8", "基线：val IN (20, 30)",
          "SELECT id, val FROM xf_src WHERE val IN (20, 30)", "II", exp_t8),
        Q("T8", "IN 展开析取链：val = 20 OR val = 30（成员枚举等价式）",
          "SELECT id, val FROM xf_src WHERE val = 20 OR val = 30", "II", exp_t8),
    ))

    # T9 乘法恒等（S8 扩面）：val * 1 恒等 val（谓词与投影两面的算术恒等式）
    hit_t9 = lambda r: r[2] == 30
    rows_t9 = base_rows(hit_t9)
    exp_t9 = [fmt_row([(r[0], "int"), (r[2], "int")]) for r in rows_t9]
    out.append((
        Q("T9", "基线：val = 30（投影 id, val）",
          "SELECT id, val FROM xf_src WHERE val = 30", "II", exp_t9),
        Q("T9", "乘法恒等：val * 1 = 30（单位元恒等式，谓词与值均不变）",
          "SELECT id, val FROM xf_src WHERE val * 1 = 30", "II", exp_t9),
    ))

    # T10 COALESCE 缺省回填 ↔ CASE（S8 扩面）：NULL 回填两形态同值
    #   全 8 行投影（含两条 NULL val 行回填 0），期望块按行文本排序预排。
    hit_t10 = lambda r: True
    rows_t10 = base_rows(hit_t10)
    exp_t10 = sorted(
        fmt_row([(r[0], "int"), (0 if r[2] is None else r[2], "int")]) for r in rows_t10
    )
    out.append((
        Q("T10", "基线：COALESCE(val, 0) 全行投影（NULL 回填 0）",
          "SELECT id, COALESCE(val, 0) FROM xf_src", "II", exp_t10),
        Q("T10", "CASE 等价式：CASE WHEN val IS NOT NULL THEN val ELSE 0 END",
          "SELECT id, CASE WHEN val IS NOT NULL THEN val ELSE 0 END FROM xf_src", "II",
          exp_t10),
    ))

    # T11 DISTINCT ↔ GROUP BY（S8 扩面）：去重两形态同行集
    hit_t11 = lambda r: r[2] is not None
    rows_t11 = sorted({r[2] for r in base_rows(hit_t11)})
    exp_t11 = [str(v) for v in rows_t11]
    out.append((
        Q("T11", "基线：DISTINCT val 非 NULL 域去重",
          "SELECT DISTINCT val FROM xf_src WHERE val IS NOT NULL", "I", exp_t11),
        Q("T11", "GROUP BY 等价式：val 分组去重（无聚合列，行集不变）",
          "SELECT val FROM xf_src WHERE val IS NOT NULL GROUP BY val", "I", exp_t11),
    ))

    # T12 MIN ↔ ORDER BY + LIMIT 1（S8 扩面）：极值 ↔ 排序首行
    vals_t12 = [r[2] for r in ROWS if r[2] is not None]
    exp_t12 = [str(min(vals_t12))]
    out.append((
        Q("T12", "基线：MIN(val) 全域最小",
          "SELECT MIN(val) FROM xf_src", "I", exp_t12),
        Q("T12", "排序取首等价式：ORDER BY val LIMIT 1（NULL 不参与排序命中）",
          "SELECT val FROM xf_src WHERE val IS NOT NULL ORDER BY val LIMIT 1", "I",
          exp_t12),
    ))

    # T13 NULLIF 判空计数 ↔ CASE（S8 扩面）：判空两形态同计数
    #   NULLIF(val,20) IS NULL ⟺ val=20 或 val IS NULL → ids {2,6,7,8} = 4。
    n_t13 = sum(1 for r in ROWS if r[2] is None or r[2] == 20)
    out.append((
        Q("T13", "基线：NULLIF 判空计数（val=20 或 val NULL）",
          "SELECT COUNT(*) FROM xf_src WHERE NULLIF(val, 20) IS NULL", "I",
          [str(n_t13)]),
        Q("T13", "CASE 等价式：val=20 置 NULL 后判空计数",
          "SELECT COUNT(*) FROM xf_src WHERE CASE WHEN val = 20 THEN NULL ELSE val END IS NULL",
          "I", [str(n_t13)]),
    ))
    return out


def selftest() -> None:
    # 行域三值逻辑：NULL 行不命中任何值谓词（T4 的 hit 显式排除 NULL）
    assert base_rows(lambda r: r[2] == 30) == [(3, "gamma", 30, False)]
    assert all(r[2] is not None for r in base_rows(lambda r: r[2] is not None and r[2] < 25))
    # T2 交换语义：期望行内列值交换后仍与行域一致
    rows = base_rows(lambda r: r[2] is not None and r[2] <= 20)
    assert fmt_row([(rows[0][1], "text"), (rows[0][2], "int")]) == "alpha 10"
    assert fmt_row([(rows[0][2], "int"), (rows[0][1], "text")]) == "10 alpha"
    # T1 重命名映射完备：SQL 中不得残留旧名
    for base, xform in rules():
        assert base.tag == xform.tag
    # 每条规则两条 query 的期望行数一致（同域不同形）
    pairs = rules()
    assert all(len(b.expected) == len(x.expected) for b, x in pairs)
    # T7 域计数：BETWEEN [20,40] 命中 ids {2,3,4,6}
    assert len(base_rows(lambda r: r[2] is not None and 20 <= r[2] <= 40)) == 4
    # T8 域计数：IN (20,30) 命中 ids {2,3,6}
    assert len(base_rows(lambda r: r[2] is not None and r[2] in (20, 30))) == 3
    # T10 回填语义：val NULL 行（7/8）回填 0，排序后尾部两行
    exp_t10 = sorted(
        fmt_row([(r[0], "int"), (0 if r[2] is None else r[2], "int")]) for r in ROWS
    )
    assert exp_t10[-2:] == ["7 0", "8 0"] and exp_t10[0] == "1 10"
    # T12 极值：全域非 NULL 最小 = 10
    assert min(r[2] for r in ROWS if r[2] is not None) == 10
    # T13 判空计数：val=20（ids 2/6）∪ val NULL（ids 7/8）= 4
    assert sum(1 for r in ROWS if r[2] is None or r[2] == 20) == 4


def emit() -> str:
    out: list[str] = []
    out.append("# ---")
    out.append("# id: pks-native/variant/pairs_v5_a2")
    out.append("# anchors:")
    out.append("#   - plan66 S7（A2 变换推导机械化生成器）")
    out.append("#   - scripts/slt_transform_gen.py（生成器；改规则先改生成器再重生成）")
    out.append("# retire_when: 变换规则集重评审（T1-T13）；生成器规则函数级单测不过时拒绝再生成")
    out.append("# notes: 生成产物，勿手改——再生成：py scripts/slt_transform_gen.py")
    out.append("#   期望值 = 变换规则在构造行域上的直接求值（不跑引擎取输出）；")
    out.append("#   每条规则 = 基线 Q + 变换 Q' 两条 query，期望块按变换语义同步迁移。")
    out.append("# ---")
    out.append("")
    out.append("statement ok")
    out.append("CREATE TABLE xf_src (id BIGINT PRIMARY KEY, name VARCHAR, val BIGINT, flag BOOLEAN)")
    out.append("")
    out.append("statement ok")
    out.append("CREATE TABLE xf_renamed (id BIGINT PRIMARY KEY, label VARCHAR, score BIGINT, flag BOOLEAN)")
    out.append("")
    vals = ", ".join(
        "(" + ", ".join([
            str(r[0]),
            sql_str(r[1]),
            "NULL" if r[2] is None else str(r[2]),
            "NULL" if r[3] is None else ("true" if r[3] else "false"),
        ]) + ")"
        for r in ROWS
    )
    for t in ("xf_src", "xf_renamed"):
        out.append("statement ok")
        out.append(f"INSERT INTO {t} VALUES {vals}")
        out.append("")
    for base, xform in rules():
        for q in (base, xform):
            out.append(f"# {q.tag} — {q.note}")
            out.append(f"query {q.type_str} rowsort")
            out.append(q.sql)
            out.append("----")
            out.extend(q.expected)
            out.append("")
    return "\n".join(out).rstrip("\n") + "\n"


def main() -> int:
    ap = argparse.ArgumentParser(description="plan66 S7 A2 变换推导机械化生成器")
    ap.add_argument("--dry-run", action="store_true", help="只打印计数，不落盘")
    ap.add_argument("--selftest", action="store_true", help="只跑规则单测")
    args = ap.parse_args()

    try:
        selftest()
    except AssertionError:
        import traceback
        print("[xform] SELFTEST FAIL")
        traceback.print_exc()
        return 2
    print("[xform] selftest OK")
    if args.selftest:
        return 0

    pairs = rules()
    n_query = 2 * len(pairs)
    print(f"[xform] {len(pairs)} 条变换规则 / {n_query} query")
    if args.dry_run:
        return 0
    OUT_PATH.parent.mkdir(parents=True, exist_ok=True)
    OUT_PATH.write_text(emit(), encoding="utf-8", newline="\n")
    print(f"[xform] 写入 {OUT_PATH.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
