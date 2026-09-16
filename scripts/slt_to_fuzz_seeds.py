#!/usr/bin/env python3
"""SLT 语料 → Fuzz 种子转换器 v1（plan41 第 36 轮：宽度 2）

把外部数据库语料（SQLite/PG/DuckDB SLT）抽取为 libFuzzer 种子，喂给对应 parser target。

目标 target 与语料映射：
  - sql_parse_fuzz         ← sqlite-slt + pg-regress-slt + duckdb-slt（全量 SQL 语句）
  - dsqp_json_fuzz         ← sqlite-slt 的 INSERT/SELECT 结果 → DSQP JSON 请求
  - filter_parse_fuzz      ← sqlite-slt 列名 + WHERE 常量 → filter 表达式 JSON
  - fulltext_tokenize_fuzz ← sqlite-slt 字符串列 → 分词输入
  - copy_rewrite_fuzz     ← pg-regress copy.slt 等 → COPY TO/FROM 方言

设计原则：
  - 采样限流：单文件最多 N 条，防止大文件瞬间压垮生成时间
  - 格式保真：产出的种子可直接喂给对应 target，不二次变异
  - Manifest 追溯：每个 target 的 seeds/ 子目录带 MANIFEST.txt 记录来源

用法：
  # 生成全部 target 的种子（采样每文件 100 条）
  python scripts/slt_to_fuzz_seeds.py

  # 仅重写 sql_parse_fuzz（采样每文件 500 条）
  python scripts/slt_to_fuzz_seeds.py --target sql_parse_fuzz --max-per-file 500

  # Dry run（只打印统计不写文件）
  python scripts/slt_to_fuzz_seeds.py --dry-run
"""

from __future__ import annotations

import argparse
import hashlib
import json
import random
import re
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Iterator, NamedTuple

# 确定性种子（让增量重跑不产生新文件名）
random.seed(42)


def _hash8(data: bytes) -> str:
    """8-char SHA1 prefix (deterministic across runs)."""
    return hashlib.sha1(data).hexdigest()[:8]

# =============================================================================
# 语料根目录（私有仓挂载点）
# =============================================================================
CORPUS_ROOT = Path("../pks-corpus/external")
SQLITE_SLT = CORPUS_ROOT / "sqlite-slt"
PG_REGRESS_SLT = CORPUS_ROOT / "pg-regress"
DUCKDB_SLT = CORPUS_ROOT / "duckdb-slt"

# =============================================================================
# 已知枚举值（用于构造合法 DSQP/filter 种子）
# =============================================================================
DSQP_OPERATIONS = [
    "insert", "update", "delete", "select", "bulk_insert", "bulk_upsert",
    "upsert", "find", "observe", "remember", "forget", "actuate",
    "aggregate", "hybridsearch", "pipeline", "recall", "saga",
    "subscribe", "textsearch", "vectorsearch",
]

AGGREGATE_FUNCTIONS = ["count", "count_distinct", "sum", "avg", "max", "min"]

FILTER_OPS = [
    "$gt", "$lt", "$gte", "$lte", "$ne", "$in", "$nin", "$all", "$between",
    "$like", "$not_like", "$regex", "$contains", "$exists", "$is_null",
]

# =============================================================================
# 内部数据结构
# =============================================================================


class SltRecord(NamedTuple):
    """SLT 文件中的一条记录（语句或查询）。"""
    kind: str  # "statement" | "query"
    sql: str
    expected: str | None = None  # query 时为结果文本


@dataclass
class SeedOutput:
    target: str
    filename: str
    content: bytes


# =============================================================================
# SLT 解析器（只抽我们关心的内容）
# =============================================================================


def iter_slt_files(root: Path, pattern: str = "*.test") -> Iterator[Path]:
    """遍历语料目录，产出 SLT 文件。

    只跳过 evidence/（sqllogictest 官方的期望结果副本，与 test/ 重复）；
    random/ 与 index/ 保留——random/ 是随机生成的海量 SQL（语法有效、形状
    怪异），恰是 fuzz 种子的黄金材料。
    """
    if not root.is_dir():
        return
    for p in root.rglob(pattern):
        if any(part == "evidence" for part in p.parts):
            continue
        yield p


def parse_slt(path: Path, max_records: int = 0) -> Iterator[SltRecord]:
    """解析单个 SLT 文件，产出记录。

    SLT 语义：空行分块。每块首行是记录头（`statement ok` / `query IIT` 等），
    其后是 SQL 文本（单条语句可跨多行）；query 块中 `----` 之后是期望结果。
    max_records 按记录数计（v1 按行计数的 bug：每文件 20 行限额只能看到
    文件头的 CREATE/INSERT，SELECT...WHERE 全部漏掉——filter_parse 因此 0 产出）。
    statement error 的 SQL 同样保留：畸形语句不 panic 正是 fuzz 不变式。
    """
    block: list[str] = []
    count = 0

    def flush() -> SltRecord | None:
        if not block:
            return None
        head = block[0]
        kind = "statement" if head.startswith("statement") else "query"
        sql_lines = block[1:]
        # query 块：截到 ---- 之前（其后是期望结果，不是 SQL）
        if kind == "query":
            for i, ln in enumerate(sql_lines):
                if ln.strip() == "----":
                    sql_lines = sql_lines[:i]
                    break
        sql = "\n".join(sql_lines).strip()
        if sql.endswith(";"):
            sql = sql[:-1].strip()
        if not sql:
            return None
        return SltRecord(kind=kind, sql=sql)

    with open(path, encoding="utf-8", errors="replace") as f:
        for raw in f:
            line = raw.rstrip("\n")
            if not line.strip():  # 空行 = 块边界
                rec = flush()
                block = []
                if rec is not None:
                    count += 1
                    yield rec
                    if max_records and count >= max_records:
                        return
                continue
            # 跳过块外杂项（control directives / 注释）
            if not block and not line.startswith(("statement", "query")):
                continue
            block.append(line)

    rec = flush()  # 文件尾（无尾空行）flush
    if rec is not None:
        yield rec


# =============================================================================
# 种子生成器
# =============================================================================


def gen_sql_parse(record: SltRecord) -> SeedOutput | None:
    """SQL 语句 → sql_parse_fuzz 种子（原始 SQL 字节）。"""
    if not record.sql:
        return None
    # 简单清理：去首尾空白
    sql = record.sql.strip()
    if not sql:
        return None
    return SeedOutput(
        target="sql_parse_fuzz",
        filename=f"sql_{_hash8(sql.encode('utf-8'))}.sql",
        content=sql.encode("utf-8"),
    )


def gen_dsqp_json(record: SltRecord) -> SeedOutput | None:
    """INSERT/SELECT → DSQP JSON 请求。"""
    sql = record.sql.strip().upper()
    if not sql:
        return None

    # 解析表名（简化版：CREATE TABLE t1(...); INSERT INTO t1 ...）
    table = "t1"
    m = re.search(r"(?:CREATE\s+TABLE|INSERT\s+INTO|FROM)\s+(\w+)", sql, re.IGNORECASE)
    if m:
        table = m.group(1)

    # 根据语句类型构造 DSQP 请求
    if sql.startswith("INSERT"):
        # INSERT → bulk_insert（确定性取值：无 random，保证重跑文件名/内容稳定）
        req = {
            "operation": "bulk_insert",
            "table": table,
            "data": [{"col1": 1, "col2": "x"}],
        }
    elif sql.startswith(("SELECT", "QUERY")):
        # SELECT → select / aggregate
        req = {
            "operation": "select",
            "table": table,
            "filters": {},
            "fields": {"*": []},
        }
        if "GROUP BY" in sql or "HAVING" in sql:
            req["operation"] = "aggregate"
            req["aggregate"] = {
                "aggregates": [
                    {"function": "count", "field": "col1"}
                ],
                "group_by": ["col2"],
            }
    elif sql.startswith("UPDATE"):
        req = {
            "operation": "update",
            "table": table,
            "filters": {"id": {"$eq": 1}},
            "data": {"col1": 10},
        }
    elif sql.startswith("DELETE"):
        req = {
            "operation": "delete",
            "table": table,
            "filters": {"id": {"$eq": 1}},
        }
    else:
        # 其他语句映射到 select
        req = {
            "operation": "select",
            "table": table,
            "filters": {},
        }

    # 确保有必填字段
    if "operation" not in req:
        return None
    if "table" not in req:
        req["table"] = "t1"

    try:
        content = json.dumps(req, ensure_ascii=False).encode("utf-8")
    except Exception:
        return None
    return SeedOutput(
        target="dsqp_json_fuzz",
        filename=f"dsqp_{_hash8(content)}.json",
        content=content,
    )


def gen_filter_parse(record: SltRecord) -> SeedOutput | None:
    """WHERE 条件 → filter 表达式 JSON（值保持语料原类型）。"""
    sql = record.sql
    # SLT 的 SQL 保留多行换行——WHERE 抽取必须 DOTALL，否则跨行子句全部失配
    m = re.search(r"\bWHERE\b\s+(.+?)(?:\bGROUP\b|\bORDER\b|\bLIMIT\b|$)", sql,
                  re.IGNORECASE | re.DOTALL)
    if not m:
        return None
    where = m.group(1).strip().rstrip(";").strip()
    if not where:
        return None

    filters: dict = {}

    # 比较类：col op value（值带引号→字符串，否则尝试数值）
    def coerce(tok: str):
        tok = tok.strip().strip("'\"")
        try:
            return int(tok)
        except ValueError:
            pass
        try:
            return float(tok)
        except ValueError:
            pass
        if tok.upper() == "NULL":
            return None
        if tok.upper() in ("TRUE", "FALSE"):
            return tok.upper() == "TRUE"
        return tok

    cmp_m = re.search(
        r"(\w+)\s*(<=|>=|<>|!=|=|<|>)\s*('([^']*)'|\"([^\"]*)\"|[\w.+-]+)",
        where, re.IGNORECASE,
    )
    if cmp_m:
        col, op = cmp_m.group(1), cmp_m.group(2).upper()
        val = coerce(cmp_m.group(3))
        op_map = {"=": "$eq", "<>": "$ne", "!=": "$ne", "<": "$lt",
                  "<=": "$lte", ">": "$gt", ">=": "$gte"}
        if op in op_map:
            filters[col] = {op_map[op]: val}

    if not filters:
        like_m = re.search(r"(\w+)\s+NOT\s+LIKE\s+'([^']*)'", where, re.IGNORECASE)
        if like_m:
            filters[like_m.group(1)] = {"$not_like": like_m.group(2)}

    if not filters:
        like_m = re.search(r"(\w+)\s+LIKE\s+'([^']*)'", where, re.IGNORECASE)
        if like_m:
            filters[like_m.group(1)] = {"$like": like_m.group(2)}

    if not filters:
        in_m = re.search(r"(\w+)\s+IN\s*\(([^)]*)\)", where, re.IGNORECASE)
        if in_m:
            vals = [coerce(v) for v in in_m.group(2).split(",") if v.strip()]
            if vals:
                filters[in_m.group(1)] = {"$in": vals}

    if not filters:
        btw_m = re.search(r"(\w+)\s+BETWEEN\s+(\S+)\s+AND\s+(\S+)", where, re.IGNORECASE)
        if btw_m:
            filters[btw_m.group(1)] = {"$between": [coerce(btw_m.group(2)), coerce(btw_m.group(3))]}

    if not filters:
        # WHERE 存在但形状不认识：产出条件骨架（AND 组合真实子条件文本）
        clause = re.split(r"\bAND\b|\bOR\b", where, flags=re.IGNORECASE)[0].strip()
        if clause:
            filters["_fuzz_clause"] = {"$regex": re.escape(clause[:60])}
        else:
            return None

    try:
        content = json.dumps(filters, ensure_ascii=False).encode("utf-8")
    except Exception:
        return None
    return SeedOutput(
        target="filter_parse_fuzz",
        filename=f"filter_{_hash8(content)}.json",
        content=content,
    )


def gen_fulltext_tokenize(record: SltRecord) -> SeedOutput | None:
    """字符串字面量 → 分词输入（取最长单引号字符串——分词器吃长文本才有戏）。"""
    sql = record.sql
    # 双引号在 SQL 里是标识符不是字符串，只抽单引号字面量
    strings = [s for s in re.findall(r"'([^']*)'", sql) if len(s) >= 3]
    if not strings:
        return None
    s = max(strings, key=len)
    content = s.encode("utf-8")
    return SeedOutput(
        target="fulltext_tokenize_fuzz",
        filename=f"text_{_hash8(content)}.txt",
        content=content,
    )


def gen_copy_rewrite(record: SltRecord) -> SeedOutput | None:
    """COPY 语句 → copy_rewrite_fuzz 种子。

    语句级匹配（v1 用 `"COPY" in sql` 子串匹配，`insert into copytest` 类
    假阳性混入 40+ 条非 COPY 语句）。
    """
    sql_u = record.sql.lstrip().upper()
    if not (sql_u.startswith("COPY ") or "\nCOPY " in sql_u):
        return None
    content = record.sql.strip().encode("utf-8")
    if not content:
        return None
    return SeedOutput(
        target="copy_rewrite_fuzz",
        filename=f"copy_{_hash8(content)}.sql",
        content=content,
    )


# =============================================================================
# 主逻辑
# =============================================================================


def collect_sources() -> dict[str, list[Path]]:
    """返回 target → 语料文件列表的映射。"""
    sources = {
        "sql_parse_fuzz": [],
        "dsqp_json_fuzz": [],
        "filter_parse_fuzz": [],
        "fulltext_tokenize_fuzz": [],
        "copy_rewrite_fuzz": [],
    }

    # sqlite-slt: 喂给 sql_parse / dsqp / filter / fulltext
    if SQLITE_SLT.is_dir():
        for p in iter_slt_files(SQLITE_SLT):
            sources["sql_parse_fuzz"].append(p)
            sources["dsqp_json_fuzz"].append(p)
            sources["filter_parse_fuzz"].append(p)
            sources["fulltext_tokenize_fuzz"].append(p)

    # pg-regress-slt: 喂给 sql_parse / dsqp / copy_rewrite
    pg_slt = Path("corpus/pg-regress-slt")
    if pg_slt.is_dir():
        for p in pg_slt.glob("*.slt"):
            sources["sql_parse_fuzz"].append(p)
            sources["dsqp_json_fuzz"].append(p)
            sources["copy_rewrite_fuzz"].append(p)

    # duckdb-slt: 喂给 sql_parse / dsqp
    if DUCKDB_SLT.is_dir():
        for p in iter_slt_files(DUCKDB_SLT):
            sources["sql_parse_fuzz"].append(p)
            sources["dsqp_json_fuzz"].append(p)

    return sources


def run_one_target(target: str, sources: list[Path], max_per_file: int, max_seeds: int, dry_run: bool) -> int:
    """为一个 target 生成种子文件。返回生成数量。超出 max_seeds 时均匀降采样。"""
    seeds_dir = Path("fuzz/seeds") / target
    if not dry_run:
        seeds_dir.mkdir(parents=True, exist_ok=True)

    gen_func = {
        "sql_parse_fuzz": gen_sql_parse,
        "dsqp_json_fuzz": gen_dsqp_json,
        "filter_parse_fuzz": gen_filter_parse,
        "fulltext_tokenize_fuzz": gen_fulltext_tokenize,
        "copy_rewrite_fuzz": gen_copy_rewrite,
    }.get(target)

    if not gen_func:
        print(f"[slt→seeds] unknown target: {target}", file=sys.stderr)
        return 0

    # 先全部收集，再降采样（保证确定性：固定 seed）
    candidates: list[tuple[bytes, SeedOutput]] = []
    seen_content = set()

    for src in sources:
        for rec in parse_slt(src, max_records=max_per_file):
            seed = gen_func(rec)
            if seed is None:
                continue
            if seed.content in seen_content:
                continue
            seen_content.add(seed.content)
            candidates.append((seed.content, seed))

    # 均匀降采样：固定 seed 后按间距抽取
    if max_seeds and len(candidates) > max_seeds:
        step = len(candidates) // max_seeds
        candidates = candidates[::step][:max_seeds]

    count = 0
    manifest = []  # [(source_file, generated_count)]

    for content, seed in candidates:
        if not dry_run:
            out_path = seeds_dir / seed.filename
            if out_path.exists():
                continue
            out_path.write_bytes(content)
        count += 1

    # manifest 简化（不追踪来源文件，因为降采样后已不成比例）
    if not dry_run and count:
        mf_path = seeds_dir / "MANIFEST.txt"
        with open(mf_path, "w", encoding="utf-8") as f:
            f.write(f"# Generated by slt_to_fuzz_seeds.py\n")
            f.write(f"# Target: {target}\n")
            f.write(f"# Total seeds: {count} (capped from {len(candidates)} candidates)\n")
            f.write(f"# Max per source file: {max_per_file}, global max: {max_seeds}\n")

    print(f"[slt→seeds] {target}: {count} seeds")
    return count


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument(
        "--target",
        default="",
        help="只生成指定 target（如 sql_parse_fuzz）；空 = 全部",
    )
    ap.add_argument(
        "--max-per-file",
        type=int,
        default=100,
        help="每个 SLT 文件最多抽取多少条记录（默认 100）",
    )
    ap.add_argument(
        "--max-seeds",
        type=int,
        default=5000,
        help="每个 target 最多生成多少种子，超出时均匀降采样（默认 5000）",
    )
    ap.add_argument(
        "--dry-run",
        action="store_true",
        help="只打印统计，不写文件",
    )
    args = ap.parse_args()

    # 检查语料根目录
    if not CORPUS_ROOT.is_dir() and not Path("corpus/pg-regress-slt").is_dir():
        print(
            f"[slt→seeds] ERROR: 语料目录不存在: {CORPUS_ROOT} 或 corpus/pg-regress-slt",
            file=sys.stderr,
        )
        return 1

    sources = collect_sources()
    targets = [args.target] if args.target else list(sources.keys())

    total = 0
    for t in targets:
        if t not in sources:
            print(f"[slt→seeds] skip unknown target: {t}", file=sys.stderr)
            continue
        n = run_one_target(t, sources[t], args.max_per_file, args.max_seeds, args.dry_run)
        total += n

    print(f"[slt→seeds] Done. Total seeds: {total}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
