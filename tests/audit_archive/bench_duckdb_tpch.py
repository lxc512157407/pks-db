#!/usr/bin/env python3
"""DuckDB TPC-H benchmark（与 PKS-DB 同查询文本对比）

输出：benches/reports/duckdb_tpch_report.md
依赖：pip install duckdb
"""

import duckdb
import time
import os
import textwrap
from pathlib import Path

REPORT_DIR = Path(__file__).parent / "reports"
REPORT_DIR.mkdir(exist_ok=True)
REPORT_PATH = REPORT_DIR / "duckdb_tpch_report.md"

SF = float(os.getenv("TPCH_SF", "1.0"))  # 默认 SF=1.0，与 PKS-DB 常量基准对齐


def generate_tpch(con: duckdb.DuckDBPyConnection, sf: float):
    """生成 TPC-H 数据（若表不存在则生成）"""
    existing = con.execute(
        "SELECT table_name FROM information_schema.tables "
        "WHERE table_name IN ('lineitem','orders','customer','nation','region','supplier','partsupp','part')"
    ).fetchall()
    if len(existing) == 8:
        print(f"[duckdb] 检测到已有 {len(existing)} 张表，跳过 dbgen")
        return

    print(f"[duckdb] 生成 TPC-H SF={sf} 数据 ...")
    t0 = time.time()
    con.execute("INSTALL tpch; LOAD tpch")
    con.execute(f"CALL dbgen(sf={sf})")
    print(f"[duckdb] dbgen 完成，耗时 {time.time()-t0:.2f}s")

    for tbl in ["nation", "region", "supplier", "customer", "part",
                "partsupp", "orders", "lineitem"]:
        cnt = con.execute(f"SELECT COUNT(*) FROM {tbl}").fetchone()[0]
        print(f"[duckdb] {tbl:12s} {cnt:>10,} 行")


# TPC-H 22 查询（与 benches/tpch_bench.rs 同文本）
QUERIES = {
    "Q1": """
        SELECT l_returnflag, l_linestatus,
               SUM(l_quantity) AS sum_qty,
               SUM(l_extendedprice) AS sum_base_price,
               COUNT(*) AS count_order
        FROM lineitem
        WHERE l_shipdate <= DATE '1998-09-02'
        GROUP BY l_returnflag, l_linestatus
        ORDER BY l_returnflag, l_linestatus
    """,
    "Q2": """
        SELECT s_acctbal, s_name, n_name, p_partkey, p_mfgr, s_address, s_phone, s_comment
        FROM part
        JOIN partsupp ON p_partkey = ps_partkey
        JOIN supplier ON ps_suppkey = s_suppkey
        JOIN nation ON s_nationkey = n_nationkey
        JOIN region ON n_regionkey = r_regionkey
        WHERE r_name = 'EUROPE'
          AND ps_supplycost = (
              SELECT MIN(ps_supplycost)
              FROM partsupp, supplier, nation, region
              WHERE p_partkey = ps_partkey
                AND ps_suppkey = s_suppkey
                AND s_nationkey = n_nationkey
                AND n_regionkey = r_regionkey
                AND r_name = 'EUROPE'
          )
        ORDER BY s_acctbal DESC, n_name, s_name, p_partkey
        LIMIT 100
    """,
    "Q3": """
        SELECT l_orderkey, SUM(l_extendedprice * (1 - l_discount)) AS revenue,
               o_orderdate, o_shippriority
        FROM customer
        JOIN orders ON c_custkey = o_custkey
        JOIN lineitem ON l_orderkey = o_orderkey
        WHERE c_mktsegment = 'BUILDING'
          AND o_orderdate < DATE '1995-03-15'
          AND l_shipdate > DATE '1995-03-15'
        GROUP BY l_orderkey, o_orderdate, o_shippriority
        ORDER BY revenue DESC, o_orderdate
        LIMIT 10
    """,
    "Q4": """
        SELECT o_orderpriority, COUNT(*) AS order_count
        FROM orders
        WHERE o_orderdate >= DATE '1993-07-01'
          AND o_orderdate < DATE '1993-10-01'
          AND EXISTS (
              SELECT 1 FROM lineitem
              WHERE l_orderkey = o_orderkey
                AND l_commitdate < l_receiptdate
          )
        GROUP BY o_orderpriority
        ORDER BY o_orderpriority
    """,
    "Q5": """
        SELECT n1.n_name, SUM(l_extendedprice * (1 - l_discount)) AS revenue
        FROM customer
        JOIN orders ON c_custkey = o_custkey
        JOIN lineitem ON l_orderkey = o_orderkey
        JOIN supplier ON l_suppkey = s_suppkey
        JOIN nation AS n1 ON s_nationkey = n1.n_nationkey
        JOIN region ON n1.n_regionkey = r_regionkey
        WHERE r_name = 'ASIA'
          AND o_orderdate >= DATE '1994-01-01'
          AND o_orderdate < DATE '1995-01-01'
        GROUP BY n1.n_name
        ORDER BY revenue DESC
    """,
    "Q6": """
        SELECT SUM(l_extendedprice * l_discount) AS revenue
        FROM lineitem
        WHERE l_shipdate >= DATE '1994-01-01'
          AND l_shipdate < DATE '1995-01-01'
          AND l_discount BETWEEN 0.06 - 0.01 AND 0.06 + 0.01
          AND l_quantity < 24
    """,
    "Q7": """
        SELECT supp_nation, cust_nation, EXTRACT(year FROM l_shipdate) AS year,
               SUM(l_extendedprice * (1 - l_discount)) AS revenue
        FROM (
            SELECT s_nationkey AS supp_nation, c_nationkey AS cust_nation, l_shipdate, l_extendedprice, l_discount
            FROM supplier
            JOIN lineitem ON s_suppkey = l_suppkey
            JOIN orders ON l_orderkey = o_orderkey
            JOIN customer ON o_custkey = c_custkey
            WHERE s_nationkey <> c_nationkey
        ) AS shipping
        JOIN nation AS n1 ON supp_nation = n1.n_nationkey
        JOIN nation AS n2 ON cust_nation = n2.n_nationkey
        WHERE ((n1.n_name = 'FRANCE'  AND n2.n_name = 'GERMANY')
            OR (n1.n_name = 'GERMANY' AND n2.n_name = 'FRANCE'))
          AND l_shipdate BETWEEN DATE '1995-01-01' AND DATE '1996-12-31'
        GROUP BY supp_nation, cust_nation, year
        ORDER BY supp_nation, cust_nation, year
    """,
    "Q8": """
        SELECT o_year, SUM(CASE WHEN nation = 'BRAZIL' THEN volume ELSE 0 END) / SUM(volume) AS mkt_share
        FROM (
            SELECT EXTRACT(year FROM o_orderdate) AS o_year,
                   l_extendedprice * (1 - l_discount) AS volume,
                   n2.n_name AS nation
            FROM part
            JOIN lineitem ON p_partkey = l_partkey
            JOIN orders ON l_orderkey = o_orderkey
            JOIN supplier ON l_suppkey = s_suppkey
            JOIN nation AS n2 ON s_nationkey = n2.n_nationkey
            JOIN region ON n2.n_regionkey = r_regionkey
            WHERE r_name = 'AMERICA'
              AND p_type = 'ECONOMY ANODIZED STEEL'
        ) AS all_nations
        GROUP BY o_year
        ORDER BY o_year
    """,
    "Q9": """
        SELECT nation, EXTRACT(year FROM o_orderdate) AS year,
               SUM(l_extendedprice * (1 - l_discount) - l_extendedprice * CAST(l_comment AS DOUBLE PRECISION)) AS profit
        FROM part
        JOIN lineitem ON p_partkey = l_partkey
        JOIN orders ON l_orderkey = o_orderkey
        JOIN supplier ON l_suppkey = s_suppkey
        JOIN nation ON s_nationkey = n_nationkey
        JOIN region ON n_regionkey = r_regionkey
        WHERE p_name LIKE '%green%'
        GROUP BY nation, year
        ORDER BY nation, year DESC
    """,
    "Q10": """
        SELECT c_custkey, c_name, SUM(l_extendedprice * (1 - l_discount)) AS revenue,
               c_acctbal, n_name, c_address, c_phone, c_comment
        FROM customer
        JOIN orders ON c_custkey = o_custkey
        JOIN lineitem ON l_orderkey = o_orderkey
        JOIN nation ON c_nationkey = n_nationkey
        WHERE o_orderdate >= DATE '1993-10-01'
          AND o_orderdate < DATE '1994-01-01'
          AND l_returnflag = 'R'
        GROUP BY c_custkey, c_name, c_acctbal, n_name, c_address, c_phone, c_comment
        ORDER BY revenue DESC
        LIMIT 20
    """,
    "Q11": """
        SELECT ps_partkey, SUM(ps_availqty * ps_supplycost) AS value
        FROM partsupp
        JOIN supplier ON s_suppkey = ps_suppkey
        JOIN nation ON s_nationkey = n_nationkey
        WHERE n_name = 'GERMANY'
        GROUP BY ps_partkey
        HAVING SUM(ps_availqty * ps_supplycost) > (
            SELECT SUM(ps_availqty * ps_supplycost) * 0.0001000000
            FROM partsupp
            JOIN supplier ON s_suppkey = ps_suppkey
            JOIN nation ON s_nationkey = n_nationkey
            WHERE n_name = 'GERMANY'
        )
        ORDER BY value DESC
    """,
    "Q12": """
        SELECT l_shipmode, SUM(CASE WHEN o_orderpriority = '1-URGENT' OR o_orderpriority = '2-HIGH' THEN 1 ELSE 0 END) AS high_line_count,
               SUM(CASE WHEN o_orderpriority <> '1-URGENT' AND o_orderpriority <> '2-HIGH' THEN 1 ELSE 0 END) AS low_line_count
        FROM orders
        JOIN lineitem ON l_orderkey = o_orderkey
        WHERE l_shipmode IN ('MAIL', 'SHIP')
          AND l_commitdate < l_receiptdate
          AND l_shipdate < l_commitdate
          AND l_receiptdate >= DATE '1994-01-01'
          AND l_receiptdate < DATE '1995-01-01'
        GROUP BY l_shipmode
        ORDER BY l_shipmode
    """,
    "Q13": """
        SELECT c_count, COUNT(*) AS cust_dist
        FROM (
            SELECT c_custkey, COUNT(o_orderkey) AS c_count
            FROM customer
            LEFT JOIN orders ON c_custkey = o_custkey
                AND o_comment NOT LIKE '%special%requests%'
            GROUP BY c_custkey
        ) AS c_orders
        GROUP BY c_count
        ORDER BY c_count, cust_dist DESC
    """,
    "Q14": """
        SELECT 100.00 * SUM(CASE WHEN p_type LIKE 'PROMO%' THEN l_extendedprice * (1 - l_discount) ELSE 0 END)
                     / SUM(l_extendedprice * (1 - l_discount)) AS promo_revenue
        FROM lineitem
        JOIN part ON p_partkey = l_partkey
        WHERE l_shipdate >= DATE '1995-09-01'
          AND l_shipdate < DATE '1995-10-01'
    """,
    "Q15": """
        WITH revenue0 AS (
            SELECT l_suppkey, SUM(l_extendedprice * (1 - l_discount)) AS total_revenue
            FROM lineitem
            WHERE l_shipdate >= DATE '1996-01-01'
              AND l_shipdate < DATE '1996-04-01'
            GROUP BY l_suppkey
        )
        SELECT s_suppkey, s_name, s_address, s_phone, total_revenue
        FROM supplier
        JOIN revenue0 ON s_suppkey = revenue0.l_suppkey
        WHERE total_revenue = (SELECT MAX(total_revenue) FROM revenue0)
        ORDER BY s_suppkey
    """,
    "Q16": """
        SELECT p_brand, p_type, p_size, COUNT(DISTINCT ps_suppkey) AS supplier_cnt
        FROM part
        JOIN partsupp ON p_partkey = ps_partkey
        WHERE p_brand <> 'Brand#45'
          AND p_type NOT LIKE 'MEDIUM POLISHED%'
          AND p_size IN (49, 14, 23, 45, 19, 3, 36, 9)
        GROUP BY p_brand, p_type, p_size
        ORDER BY supplier_cnt DESC, p_brand, p_type, p_size
    """,
    "Q17": """
        SELECT AVG(l_extendedprice) AS avg_yearly
        FROM lineitem
        JOIN part ON p_partkey = l_partkey
        WHERE p_brand = 'Brand#23'
          AND p_container = 'MED BOX'
          AND l_quantity < (
              SELECT 0.2 * AVG(l_quantity)
              FROM lineitem
              WHERE l_partkey = part.p_partkey
          )
    """,
    "Q18": """
        SELECT c_name, COUNT(*) AS order_count, SUM(l_extendedprice * (1 - l_discount)) AS revenue
        FROM customer
        JOIN orders ON c_custkey = o_custkey
        JOIN lineitem ON l_orderkey = o_orderkey
        WHERE o_orderdate >= DATE '1993-03-01'
          AND o_orderdate < DATE '1995-03-01'
          AND l_commitdate < l_receiptdate
        GROUP BY c_name, o_custkey, o_orderdate, o_orderkey
        HAVING COUNT(*) > 10
        ORDER BY revenue DESC
        LIMIT 100
    """,
    "Q19": """
        SELECT SUM(l_extendedprice * (1 - l_discount)) AS revenue
        FROM lineitem
        JOIN part ON p_partkey = l_partkey
        WHERE (p_brand = 'Brand#12' AND p_container IN ('SM CASE', 'SM BOX', 'SM PACK', 'SM PKG') AND l_quantity BETWEEN 1 AND 11 AND p_size BETWEEN 1 AND 5)
           OR (p_brand = 'Brand#23' AND p_container IN ('MED BAG', 'MED BOX', 'MED PKG', 'MED PACK') AND l_quantity BETWEEN 10 AND 20 AND p_size BETWEEN 1 AND 10)
           OR (p_brand = 'Brand#34' AND p_container IN ('LG CASE', 'LG BOX', 'LG PACK', 'LG PKG') AND l_quantity BETWEEN 20 AND 30 AND p_size BETWEEN 1 AND 15)
    """,
    "Q20": """
        SELECT s_name, s_address
        FROM supplier
        JOIN nation ON s_nationkey = n_nationkey
        WHERE n_name = 'JAPAN'
          AND EXISTS (
              SELECT 1 FROM partsupp
              JOIN lineitem ON l_partkey = ps_partkey AND l_suppkey = ps_suppkey
              WHERE ps_suppkey = s_suppkey
                AND l_shipdate >= DATE '1995-01-01'
                AND l_shipdate < DATE '1996-01-01'
              GROUP BY l_partkey
              HAVING SUM(l_quantity) > 0.5 * (
                  SELECT SUM(l_quantity)
                  FROM partsupp
                  WHERE ps_partkey = partsupp.l_partkey
              )
          )
        ORDER BY s_name
    """,
    "Q21": """
        SELECT s_name, COUNT(*) AS numwait
        FROM supplier
        JOIN lineitem l1 ON s_suppkey = l1.l_suppkey
        JOIN orders ON l1.l_orderkey = o_orderkey
        JOIN lineitem l2 ON o_orderkey = l2.l_orderkey AND l1.l_linenumber = l2.l_linenumber + 1
        WHERE o_orderstatus = 'F'
          AND l1.l_receiptdate > l1.l_commitdate
          AND l2.l_receiptdate > l2.l_commitdate
          AND EXISTS (
              SELECT 1 FROM nation WHERE n_nationkey = s_nationkey AND n_name = 'SAUDI ARABIA'
          )
        GROUP BY s_name
        ORDER BY numwait DESC
        LIMIT 100
    """,
    "Q22": """
        SELECT cntrycode, COUNT(*) AS numcust, SUM(c_acctbal) AS totacctbal
        FROM (
            SELECT SUBSTRING(c_phone FROM 1 FOR 2) AS cntrycode, c_acctbal
            FROM customer
            WHERE c_phone IN ('13', '31', '23', '29', '30', '18', '17')
              AND c_acctbal > (
                  SELECT AVG(c_acctbal)
                  FROM customer
                  WHERE c_acctbal > 0.00
                    AND c_phone IN ('13', '31', '23', '29', '30', '18', '17')
              )
              AND NOT EXISTS (
                  SELECT 1 FROM orders WHERE o_custkey = c_custkey
              )
        ) AS custsale
        GROUP BY cntrycode
        ORDER BY cntrycode
    """,
}


def run_queries(con: duckdb.DuckDBPyConnection) -> dict:
    results = {}
    for name, sql in QUERIES.items():
        # DuckDB 自动缓存执行计划，先 WARMUP 一次再计时
        try:
            con.execute(sql)
        except Exception as e:
            results[name] = {"rows": 0, "ms": 0.0, "error": str(e)}
            continue

        t0 = time.perf_counter()
        rows = con.execute(sql).fetchall()
        ms = (time.perf_counter() - t0) * 1000
        results[name] = {"rows": len(rows), "ms": round(ms, 1)}
        print(f"[duckdb] {name:4s} {len(rows):5d} 行  {ms:8.1f} ms")
    return results


def build_report(results: dict, sf: float, elapsed: float) -> str:
    lines = []
    lines.append("# DuckDB TPC-H Benchmark 报告\n")
    lines.append(f"> 数据集：TPC-H SF={sf}（lineitem ~{int(6001215*sf):,} 行）\n")
    lines.append(f"> 硬件：同机（Windows/x86_64，与 PKS-DB 报告同环境）\n")
    lines.append(f"> 引擎：DuckDB v{duckdb.__version__}（Python API，默认配置）\n")
    lines.append(f"> 生成+查询总耗时：{elapsed:.2f}s\n")
    lines.append("## 查询结果\n")
    lines.append("| 查询 | 返回行数 | 耗时(ms) |")
    lines.append("|:---|---:|---:|")
    for q in sorted(results):
        r = results[q]
        if "error" in r:
            lines.append(f"| {q} | ERROR | {r['error']} |")
        else:
            lines.append(f"| {q} | {r['rows']:,} | {r['ms']:.1f} |")
    lines.append("")
    lines.append("## 查询 SQL\n")
    for name, sql in sorted(QUERIES.items()):
        lines.append(f"### {name}\n")
        lines.append("```sql")
        lines.append(textwrap.dedent(sql).strip())
        lines.append("```\n")
    return "\n".join(lines)


def main():
    con = duckdb.connect()
    generate_tpch(con, SF)

    print(f"\n[duckdb] 开始跑 TPC-H 22 查询（SF={SF}）...")
    t0 = time.time()
    results = run_queries(con)
    elapsed = time.time() - t0
    print(f"[duckdb] 全部查询完成，总耗时 {elapsed:.2f}s\n")

    report = build_report(results, SF, elapsed)
    REPORT_PATH.write_text(report, encoding="utf-8")
    print(f"[duckdb] 报告已写入 {REPORT_PATH}")


if __name__ == "__main__":
    main()
