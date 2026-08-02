#!/usr/bin/env python3
"""
PKS-DB vs PostgreSQL / MySQL 性能对比测试

使用方法:
  # PostgreSQL
  python3 benchmarks/db_compare/db_compare.py --db postgresql --host localhost --port 5432 --user postgres --db bench

  # MySQL
  python3 benchmarks/db_compare/db_compare.py --db mysql --host localhost --port 3306 --user root --db bench

前置条件:
  pip install psycopg2-binary mysql-connector-python

输出:
  benchmarks/db_compare/results/db_compare_<db>_<timestamp>.md
"""

import argparse
import csv
import os
import random
import sys
import time
from pathlib import Path

# ── 25 列 Schema 定义（与 PKS-DB make_schema_25col 对齐） ──
COLUMNS = (
    ["id"]
    + [f"i64_{i}" for i in range(7)]
    + [f"f64_{i}" for i in range(5)]
    + [f"bool_{i}" for i in range(2)]
    + [f"str_{i}" for i in range(11)]
)

N_COLS = len(COLUMNS)  # 26


def gen_row(row_id: int) -> list:
    """生成一行数据，与 PKS-DB gen_rows 内容一致"""
    return [
        row_id,  # id
        row_id * 7,  # i64_0
        row_id * 7 + 1,  # i64_1
        row_id * 7 + 2,
        row_id * 7 + 3,
        row_id * 7 + 4,
        row_id * 7 + 5,
        row_id * 7 + 6,  # i64_6
        row_id * 0.001,  # f64_0
        row_id * 0.002,
        row_id * 0.003,
        row_id * 0.004,
        row_id * 0.005,  # f64_4
        row_id % 2 == 0,  # bool_0
        row_id % 3 == 0,  # bool_1
        f"v_{row_id}_0",
        f"v_{row_id}_1",
        f"v_{row_id}_2",
        f"v_{row_id}_3",
        f"v_{row_id}_4",
        f"v_{row_id}_5",
        f"v_{row_id}_6",
        f"v_{row_id}_7",
        f"v_{row_id}_8",
        f"v_{row_id}_9",
        f"v_{row_id}_10",
    ]


def gen_csv(path: str, n_rows: int):
    """生成 CSV 文件供 COPY / LOAD DATA 使用"""
    with open(path, "w", newline="") as f:
        writer = csv.writer(f)
        for i in range(n_rows):
            writer.writerow(gen_row(i))
    print(f"CSV 生成完成: {path} ({n_rows} 行)")


# ── PostgreSQL 测试 ──
def bench_postgresql(host, port, user, password, database, n_rows):
    import psycopg2

    conn = psycopg2.connect(
        host=host, port=port, user=user, password=password, dbname=database
    )
    conn.autocommit = True
    cur = conn.cursor()

    # 建表
    sql_dir = Path(__file__).parent / "sql"
    schema_sql = (sql_dir / "pg_schema_25col.sql").read_text()
    cur.execute(schema_sql)
    print("PostgreSQL: 建表完成")

    # 生成 CSV
    csv_path = Path(__file__).parent / "data_25col.csv"
    gen_csv(str(csv_path), n_rows)

    results = {}

    # 1. 写入吞吐（COPY）
    t0 = time.perf_counter()
    with open(csv_path, "r") as f:
        cur.copy_expert("COPY bench_25col FROM STDIN WITH CSV", f)
    write_us = (time.perf_counter() - t0) * 1_000_000
    results["write_rows_s"] = n_rows / (write_us / 1_000_000)
    results["write_us"] = write_us

    # 2. 点查 P99
    n_queries = min(100_000, n_rows)
    rng = random.Random(42)
    latencies = []
    for _ in range(n_queries):
        k = rng.randint(0, n_rows - 1)
        t0 = time.perf_counter()
        cur.execute("SELECT * FROM bench_25col WHERE id = %s", (k,))
        cur.fetchone()
        latencies.append((time.perf_counter() - t0) * 1_000_000)
    latencies.sort()
    results["point_p50_us"] = latencies[len(latencies) // 2]
    results["point_p99_us"] = latencies[int(len(latencies) * 0.99)]

    # 3. 范围扫描（10% 数据）
    scan_end = n_rows // 10
    t0 = time.perf_counter()
    cur.execute("SELECT * FROM bench_25col WHERE id < %s", (scan_end,))
    rows = cur.fetchall()
    results["scan_ms"] = (time.perf_counter() - t0) * 1000

    # 4. 聚合 SUM
    t0 = time.perf_counter()
    cur.execute("SELECT SUM(i64_0) FROM bench_25col")
    cur.fetchone()
    results["agg_ms"] = (time.perf_counter() - t0) * 1000

    # 5. 更新吞吐
    n_updates = min(10_000, n_rows)
    t0 = time.perf_counter()
    for i in range(n_updates):
        cur.execute("UPDATE bench_25col SET i64_0 = 999 WHERE id = %s", (i,))
    results["update_ops"] = n_updates / (time.perf_counter() - t0)

    # 6. 删除吞吐
    n_deletes = min(10_000, n_rows)
    # 用临时表避免影响后续测试
    cur.execute("CREATE TEMPORARY TABLE del_keys AS SELECT id FROM bench_25col LIMIT %s", (n_deletes,))
    t0 = time.perf_counter()
    cur.execute("DELETE FROM bench_25col WHERE id IN (SELECT id FROM del_keys)")
    results["delete_ops"] = n_deletes / (time.perf_counter() - t0)

    cur.close()
    conn.close()
    return results


# ── MySQL 测试 ──
def bench_mysql(host, port, user, password, database, n_rows):
    import mysql.connector

    conn = mysql.connector.connect(
        host=host, port=port, user=user, password=password, database=database
    )
    conn.autocommit = True
    cur = conn.cursor()

    # 建表
    sql_dir = Path(__file__).parent / "sql"
    for stmt in (sql_dir / "mysql_schema_25col.sql").read_text().split(";"):
        stmt = stmt.strip()
        if stmt and not stmt.startswith("--"):
            cur.execute(stmt)
    print("MySQL: 建表完成")

    # 生成 CSV
    csv_path = Path(__file__).parent / "data_25col.csv"
    gen_csv(str(csv_path), n_rows)

    results = {}

    # 1. 写入吞吐（LOAD DATA）
    t0 = time.perf_counter()
    cur.execute(
        f"LOAD DATA LOCAL INFILE '{csv_path}' INTO TABLE bench_25col "
        f"FIELDS TERMINATED BY ',' LINES TERMINATED BY '\n'"
    )
    write_us = (time.perf_counter() - t0) * 1_000_000
    results["write_rows_s"] = n_rows / (write_us / 1_000_000)
    results["write_us"] = write_us

    # 2. 点查 P99
    n_queries = min(100_000, n_rows)
    rng = random.Random(42)
    latencies = []
    for _ in range(n_queries):
        k = rng.randint(0, n_rows - 1)
        t0 = time.perf_counter()
        cur.execute("SELECT * FROM bench_25col WHERE id = %s", (k,))
        cur.fetchone()
        latencies.append((time.perf_counter() - t0) * 1_000_000)
    latencies.sort()
    results["point_p50_us"] = latencies[len(latencies) // 2]
    results["point_p99_us"] = latencies[int(len(latencies) * 0.99)]

    # 3. 范围扫描
    scan_end = n_rows // 10
    t0 = time.perf_counter()
    cur.execute("SELECT * FROM bench_25col WHERE id < %s", (scan_end,))
    cur.fetchall()
    results["scan_ms"] = (time.perf_counter() - t0) * 1000

    # 4. 聚合
    t0 = time.perf_counter()
    cur.execute("SELECT SUM(i64_0) FROM bench_25col")
    cur.fetchone()
    results["agg_ms"] = (time.perf_counter() - t0) * 1000

    # 5. 更新
    n_updates = min(10_000, n_rows)
    t0 = time.perf_counter()
    for i in range(n_updates):
        cur.execute("UPDATE bench_25col SET i64_0 = 999 WHERE id = %s", (i,))
    results["update_ops"] = n_updates / (time.perf_counter() - t0)

    # 6. 删除
    n_deletes = min(10_000, n_rows)
    t0 = time.perf_counter()
    for i in range(n_deletes):
        cur.execute("DELETE FROM bench_25col WHERE id = %s", (i,))
    results["delete_ops"] = n_deletes / (time.perf_counter() - t0)

    cur.close()
    conn.close()
    return results


def fmt_num(n: float) -> str:
    if n >= 1_000_000:
        return f"{n / 1_000_000:.2f}M"
    elif n >= 1_000:
        return f"{n / 1_000:.1f}K"
    return f"{n:.1f}"


def write_report(db_name: str, results: dict, n_rows: int):
    out_dir = Path(__file__).parent / "results"
    out_dir.mkdir(exist_ok=True)
    ts = time.strftime("%Y%m%d_%H%M%S")
    out_path = out_dir / f"db_compare_{db_name}_{ts}.md"

    with open(out_path, "w", encoding="utf-8") as f:
        f.write(f"# {db_name} 对比测试报告\n\n")
        f.write(f"**数据量**: {n_rows:,} 行 / {N_COLS} 列\n\n")
        f.write("| 指标 | 结果 |\n|------|------|\n")
        f.write(f"| 写入吞吐 | {fmt_num(results['write_rows_s'])} rows/s |\n")
        f.write(f"| 点查 P50 | {results['point_p50_us']:.1f} µs |\n")
        f.write(f"| 点查 P99 | {results['point_p99_us']:.1f} µs |\n")
        f.write(f"| 范围扫描(10%) | {results['scan_ms']:.1f} ms |\n")
        f.write(f"| 聚合 SUM | {results['agg_ms']:.1f} ms |\n")
        f.write(f"| 更新吞吐 | {fmt_num(results['update_ops'])} ops/s |\n")
        f.write(f"| 删除吞吐 | {fmt_num(results['delete_ops'])} ops/s |\n")

    print(f"\n报告已保存: {out_path}")
    return out_path


def main():
    parser = argparse.ArgumentParser(description="PKS-DB vs PostgreSQL/MySQL 性能对比")
    parser.add_argument("--db", choices=["postgresql", "mysql"], required=True)
    parser.add_argument("--host", default="localhost")
    parser.add_argument("--port", type=int, default=None)
    parser.add_argument("--user", default="postgres")
    parser.add_argument("--password", default="")
    parser.add_argument("--database", default="bench")
    parser.add_argument("--rows", type=int, default=1_000_000, help="测试行数")
    args = parser.parse_args()

    port = args.port or (5432 if args.db == "postgresql" else 3306)

    print(f"=== {args.db} 对比测试 ===")
    print(f"  Host: {args.host}:{port}")
    print(f"  User: {args.user}")
    print(f"  Database: {args.database}")
    print(f"  Rows: {args.rows:,}")
    print()

    if args.db == "postgresql":
        results = bench_postgresql(
            args.host, port, args.user, args.password, args.database, args.rows
        )
    else:
        results = bench_mysql(
            args.host, port, args.user, args.password, args.database, args.rows
        )

    write_report(args.db, results, args.rows)

    # 打印汇总
    print("\n=== 结果汇总 ===")
    for k, v in results.items():
        print(f"  {k}: {v}")


if __name__ == "__main__":
    main()