#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""MTR 语料错误三分法挖掘（2026-09-26）：stmt_error 到底为什么错？

把 SLT 台账（slt-ledger JSON）里的 stmt_error 逐条归因到四类，驱动清偿决策：

  A mysql_dialect   MySQL 特有语法/面（SHOW/LOCK/HANDLER/XA/DELIMITER 残留/
                    information_schema 表缺失/SET 变量语法等）——**非缺陷**，
                    DataFusion 单机执行器不打算支持；转换器 skip 面的漏网。
  B df_upstream     DataFusion 上游能力边界（ParserError/feature not implemented/
                    not currently supported/Unsupported …）——上游缺语法/函数，
                    **非我们的 bug**；可挂 DF 能力差距台账或推上游。
  C engine_bug      可疑信号——NOT NULL/constraint/coerce/类型转换等在引擎
                    语义面报错，SQL 本身是标准 SQL。**要人看**：可能是我们
                    的 bug，也可能是方言差异；输出逐条明细供深挖。
  D cascade         级联错误——前文 CREATE 失败导致后续 INSERT/SELECT 找不到
                    表/字段。真因在前面的 A/B/C，不独立计账。

分类优先级 D > A > B > C（级联先剥离，剩下的按特征词判）。

用法：py -3 scripts/mtr_err_triage.py <ledger-dir-or.json> [--out report.md]
      支持目录（读 slt-ledger-latest.json）或直接 json 路径。
"""

import argparse
import json
import os
import re
import sys
from collections import Counter, defaultdict

# A 类：MySQL 特有面特征（语句前缀 + 报错特征词）
A_SQL_PREFIX = (
    "show ", "describe ", "desc ", "explain ", "analyze ", "optimize ",
    "repair ", "check ", "checksum ", "flush ", "lock ", "unlock ",
    "handler ", "load data", "prepare ", "execute ", "deallocate ",
    "signal ", "resignal ", "xa ", "binlog ", "purge ", "change ",
    "start slave", "stop slave", "reset slave", "cache index",
    "create procedure", "drop procedure", "call ", "create function",
    "drop function", "create trigger", "drop trigger", "create event",
    "set @@", "set global", "set session", "set @", "use ", "help ",
    "kill ", "reset master", "start group_replication", "stop group_replication",
    "install ", "uninstall ", "alter tablespace", "create tablespace",
    "create server", "create logfile", "create undo",
)
A_ERR_MARKERS = (
    "not found | SQL: show", "SHOW TABLES IN not supported",
    "SHOW not supported", "SHOW.*not supported",
    "information_schema", "performance_schema", "sys.",
    "mysql.user", "mysql.db", "mysql.tables_priv",
    "_tidb_rowid", "tidb_", "__tikv", "engine=innodb", "ENGINE=InnoDB",
    "auto_increment", "AUTO_INCREMENT", "charset", "CHARSET",
    "collate", "generated column", "check constraint",
    # 2026-09-26 收紧：MySQL 会话/系统变量与用户变量语法（@@var/@var:=）
    "has no type information", 'variable ["@@', 'variable ["@',
    # MySQL 特有引用形态：反引号别名（'alias' 单引号字符串作列别名）残留
    "with_alias", "'with_alias'",
)
# B 类：DataFusion 上游边界特征
B_ERR_MARKERS = (
    "this feature is not implemented",
    "not currently supported",
    "unsupported sql statement",
    "unsupported logical plan",
    "unsupported ast node",
    "parsererror",
    "expected:",  # sqlparser-rs 期望 token
    "expected an sql statement",
    "expected end of statement",
    "expected select",
    "expected an explain format",
    "expected add, rename",
    "only `drop table/view/schema",
    "sql syntax error",
    "not yet implemented",
    # 2026-09-26 收紧：DF 函数面缺口（Invalid function elt/field 等 MySQL 函数）
    "invalid function",
    "did you mean",
    # DF 语义边界：非唯一投影名/rollup 组合/一元超界等规划器拒绝面
    "projections require unique expression names",
    "column in select must be in group by",
    "only supports signed numeric",
    "tokenizererror",
    # 2026-09-26 人工复核追加：行值 IN 子查询 / 递归 CTE limit 语义 / ANY-ALL 子查询
    "too many columns",
    "recursive query aborted",
    "check optimizer-specific invariants",
)
# D 类：级联特征（表/字段不存在且语句本身是常规 DML/DQL）
D_ERR_MARKERS = (
    "table 'datafusion.public.", "table \"datafusion.public.",
    "no field named", "schema error: no field",
    "table or view not found",
)
D_TABLE_NOT_FOUND = re.compile(
    r"table '[^']*(?:public|mysql|information_schema)[^']*' not found", re.I)
# C 类：引擎语义面（落在标准 SQL 上的行为性报错）
C_ERR_MARKERS = (
    "not null constraint", "constraint failed", "violates",
    "failed to coerce", "coercion", "type mismatch",
    "division by zero", "overflow", "out of range",
    "invalid argument", "datetime", "date format", "incorrect ",
    "truncated", "data too long", "duplicate entry",
    "cannot cast", "cast error",
)


def first_sql_word(sql):
    m = re.match(r"\s*([A-Za-z]+)", sql or "")
    return (m.group(1).lower() if m else "")


def classify(entry, cascade_files_tables):
    sql = (entry.get("sql") or "").strip()
    det = entry.get("detail") or ""
    low = det.lower()
    sql_low = sql.lower()

    # D 级联：报错是表/字段不存在，且该 (file, 缺表) 已有更早的失败 DDL
    m = D_TABLE_NOT_FOUND.search(det)
    if m or "no field named" in low:
        missing = (m.group(0) if m else det[:80]).lower()
        key = (entry.get("file"), missing)
        # 报错前同文件已有 DDL 失败记录 → 级联
        if key in cascade_files_tables or re.match(
                r"(insert|select|update|delete|with)\b", sql_low):
            # 保守判定：DML/DQL 找不到对象，而文件内存在任何更早的 DDL 错误
            return "D_cascade"
    # A：MySQL 特有语句前缀 或 特有面报错特征
    if any(sql_low.startswith(p) for p in A_SQL_PREFIX):
        return "A_mysql_dialect"
    if any(k in low for k in A_ERR_MARKERS):
        return "A_mysql_dialect"
    # B：DataFusion 上游
    if any(k in low for k in B_ERR_MARKERS):
        return "B_df_upstream"
    # C：引擎语义面
    if any(k in low for k in C_ERR_MARKERS):
        return "C_engine_bug"
    # 其余 DML/DQL 的表缺失归级联（最常见形态）
    if any(k in low for k in D_ERR_MARKERS):
        return "D_cascade"
    if any(k in low for k in D_ERR_MARKERS):
        return "D_cascade"
    return "C_engine_bug" if "datafusion execution failed" in low or low else "C_engine_bug"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("ledger", help="ledger 目录（含 slt-ledger-latest.json）或 json 路径")
    ap.add_argument("--out", default="", help="报告输出路径（默认 target/mtr_err_triage_<name>.md）")
    args = ap.parse_args()

    path = args.ledger
    if os.path.isdir(path):
        path = os.path.join(path, "slt-ledger-latest.json")
    name = os.path.basename(os.path.dirname(path)) or os.path.basename(path)
    j = json.load(open(path, encoding="utf-8"))
    entries = j.get("entries", [])

    # 预扫：每文件出现过的 DDL 失败集合（判级联用）
    ddl_failed_tables = defaultdict(set)
    for e in entries:
        if e.get("kind") == "stmt_error" and re.match(
                r"(create|alter|drop)\b", (e.get("sql") or "").lower()):
            ddl_failed_tables[e.get("file")].add(e.get("sql", "")[:60])

    errs = [e for e in entries if e.get("kind") in ("stmt_error", "expected_error_not_raised")]
    buckets = defaultdict(list)
    for e in errs:
        buckets[classify(e, ddl_failed_tables)].append(e)

    total = len(errs)
    order = ["A_mysql_dialect", "B_df_upstream", "C_engine_bug", "D_cascade"]
    title = f"MTR 错误三分法报告：{name}（错误总数 {total}）"
    lines = [f"# {title}", "",
             f"- 台账：`{path}`",
             f"- 生成：本脚本机械分类（D 级联先剥离 > A 方言 > B 上游 > C 引擎），C 类需人工复核",
             ""]
    for k in order:
        items = buckets.get(k, [])
        pct = (len(items) * 100.0 / total) if total else 0
        lines.append(f"## {k}：{len(items)}（{pct:.1f}%）")
        lines.append("")
        if k == "C_engine_bug":
            lines.append("> ⚠️ 可疑信号池——标准 SQL 在引擎语义面报错，可能是我们的 bug（也可能是方言差异），逐条附后。")
            lines.append("")
        # 报错原因聚类 top
        reason = Counter()
        for e in items:
            d = e.get("detail") or ""
            reason[re.sub(r"'[^']*'", "'…'", d.split(" | SQL:")[0])[:120]] += 1
        for r, n in reason.most_common(15):
            lines.append(f"- `{n:>5}`  {r}")
        lines.append("")
        if k == "C_engine_bug":
            lines.append("### C 类逐条明细（供深挖，最多 200 条）")
            lines.append("")
            for e in items[:200]:
                sql = (e.get("sql") or "").replace("\n", " ")[:160]
                det = (e.get("detail") or "").split(" | SQL:")[0][:160]
                lines.append(f"- `{e.get('file')}:{e.get('line')}` **{sql}`` → {det}")
            lines.append("")

    out = args.out or f"target/mtr_err_triage_{name}.md"
    with open(out, "w", encoding="utf-8") as fh:
        fh.write("\n".join(lines))
    print(title)
    for k in order:
        n = len(buckets.get(k, []))
        print(f"  {k:<16} {n:>6}  ({(n*100.0/total if total else 0):.1f}%)")
    print(f"报告: {out}")


if __name__ == "__main__":
    main()
