#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""PKS vs PG+pgvector 带过滤 KNN 的**同口径**公平对拍（PG 侧）。

为什么要有这个脚本
------------------
`docs/benchmarks/pks-vs-pgvector-headtohead-2026.md` 里的 PG 数字是经
psycopg2 **过 wire** 测的（含 TCP + 协议 + parse/plan + 执行 + 序列化），
而当时的 PKS 数字是**进程内直调** executor（零网络税）。这两边直接比是错的：

  - 端到端比 ⇒ PG 背负整套 wire 开销，对 PG 不公平（PKS 占便宜）；
  - 只比一方的最优口径 ⇒ 没法回答 "凭什么用你"。

本脚本把 PG 侧**拆成两个口径**，让跨系统对比第一次有了明确的横轴：

  ① e2e    —— server-side PREPARE + EXECUTE + fetchall：真实客户端体验，
              含网络与序列化，但**不含**每轮的 parse/plan（用 PREPARE 剥离）。
  ② server —— `EXPLAIN (ANALYZE, TIMING OFF)` 的 Execution Time：
              服务端内部耗时。**这才是与 PKS 进程内直调可比的那一层。**

同时对四种 PG 执行形态取数，避免"只跟 PG 的默认行为比"这种挑软柿子：

  - gold    强制 Seq Scan ⇒ 精确解（也是 Recall 的分母）
  - off     `hnsw.iterative_scan = off` —— pgvector 出厂默认行为
  - strict  `= strict_order` —— 持续扫描直到凑满且保证距离序准确
  - relaxed `= relaxed_order` —— 允许轻微乱序，换取速度

并**记录每个形态实际返回的行数**：PG 默认形态带 filter 时可能**不足 K 行**
（HNSW 只回 ef_search 个候选，过滤后不够就少给），这与 PKS post-filter
「保证返回 K 行」是不同的语义契约，必须如实测出而不是抹平。

用法（Windows 侧直连 WSL 端口转发出来的 PG，绕开被禁的 wsl.exe）：
    python pg_knn_postfilter.py --setup
    python pg_knn_postfilter.py --bench
    python pg_knn_postfilter.py --bench --nq 200   # 快速冒烟

连接参数可用环境变量覆盖：PGHOST/PGPORT/PGUSER/PGPASSWORD/PGDATABASE。
"""

import argparse
import io
import math
import os
import random
import statistics
import time

import psycopg2

# ---------------------------------------------------------------- 口径常量
# 与 crates/pks-datafusion/src/router/knn_bridge_probe_tests.rs
# ::bench_knn_postfilter_gain 以及 bench_pg_compare.rs 严格一致。
N = 20_000
DIM = 128
K = 10
NQ = 1_000
SEED = 42

DSN = dict(
    host=os.environ.get("PGHOST", "127.0.0.1"),
    port=int(os.environ.get("PGPORT", "5432")),
    user=os.environ.get("PGUSER", "postgres"),
    password=os.environ.get("PGPASSWORD", "pksbench2026"),
    dbname=os.environ.get("PGDATABASE", "bench"),
)

# 两张表 = 两档索引构建参数：
#   pg_default —— pgvector 出厂默认（m=16, ef_construction=64）
#   pg_tuned   —— 对齐 PKS `HnswConfig::default()`（m=16, ef_construction=200）
# 不这么做的话，"比参数调优差一方的默认値赢" 是挑软柿子，不是真实结论。
TABLES = {
    "pg_default": dict(m=16, ef_construction=64, ef_search=40),
    "pg_tuned": dict(m=16, ef_construction=200, ef_search=100),
}

# iterative_scan 模式。pgvector ≥ 0.8 才支持该 GUC。
SCAN_MODES = ["off", "strict_order", "relaxed_order"]


# ---------------------------------------------------------------- 数据生成
def gen_rows(n, dim, seed=SEED):
    """(id, cat, '[...]') 三元组流。向量为 [-0.5,0.5] 均匀后**归一化到单位球**，
    与 PKS bench 的生成方式一致（余弦距离对缩放不变，但球的分布会影响 HNSW
    图质量 ⇒ 必须对齐，否则两边不可比）。"""
    rng = random.Random(seed)
    for i in range(n):
        v = [rng.random() - 0.5 for _ in range(dim)]
        norm = math.sqrt(sum(x * x for x in v)) or 1.0
        v = [x / norm for x in v]
        yield i, i % 10, "[" + ",".join(f"{x:.6f}" for x in v) + "]"


def gen_queries(nq, dim):
    """NQ 个**互不相同**的查询 + 各自独立的过滤值。

    与旧版 PG 对拍 `bench_pg_compare.rs::build_store()` 保持一致；之所以强调
    "互不相同"，是因为 PKS 侧 bench 曾犯过"同一个 q 跑 1000 次"的错 —— 那会
    专门喂养 TransQL 的学习闭环，使索引针对这一条收敛，对照组全部失真。"""
    rng = random.Random(SEED + 1)
    out = []
    for _ in range(nq):
        v = [rng.random() - 0.5 for _ in range(dim)]
        norm = math.sqrt(sum(x * x for x in v)) or 1.0
        v = [x / norm for x in v]
        out.append(("[" + ",".join(f"{x:.6f}" for x in v) + "]", rng.randrange(10)))
    return out


# ---------------------------------------------------------------- setup
def setup(conn, args):
    cur = conn.cursor()
    cur.execute("CREATE EXTENSION IF NOT EXISTS vector")
    conn.commit()

    for name, cfg in TABLES.items():
        print(f"[setup] {name}  m={cfg['m']} ef_construction={cfg['ef_construction']}")
        cur.execute(f"DROP TABLE IF EXISTS {name} CASCADE")
        cur.execute(
            f"CREATE TABLE {name} (id int primary key, cat int, embedding vector({DIM}))"
        )
        conn.commit()

        buf = io.StringIO()
        for (i, cat, vec) in gen_rows(args.n, args.dim):
            buf.write(f"{i}\t{cat}\t{vec}\n")
        buf.seek(0)
        t = time.perf_counter()
        cur.copy_expert(f"COPY {name} (id, cat, embedding) FROM STDIN", buf)
        conn.commit()
        print(f"        load {args.n} rows in {time.perf_counter() - t:.1f}s")

        t = time.perf_counter()
        cur.execute(
            f"CREATE INDEX {name}_emb_idx ON {name} USING hnsw "
            f"(embedding vector_cosine_ops) "
            f"WITH (m={cfg['m']}, ef_construction={cfg['ef_construction']})"
        )
        conn.commit()
        print(f"        build hnsw in {time.perf_counter() - t:.1f}s")
        cur.execute(f"ANALYZE {name}")
        conn.commit()
    cur.close()


# ---------------------------------------------------------------- bench 工具
def pct(samples):
    """返回 (avg, p50, p95)，单位 µs。samples 为秒。"""
    us = sorted(s * 1e6 for s in samples)
    return (
        sum(us) / len(us),
        us[len(us) // 2],
        us[min(len(us) - 1, len(us) * 95 // 100)],
    )


def run_e2e(cur, stmt, params):
    """口径①：真实客户端往返（含网络 + 协议 + 执行 + 取回序列化）。
    server-side PREPARE 已把 parse/plan 剥离出去。"""
    t = time.perf_counter()
    cur.execute(f"EXECUTE {stmt} (%s, %s)", params)
    rows = cur.fetchall()
    return time.perf_counter() - t, [r[0] for r in rows]


def run_server(cur, stmt, params):
    """口径②：服务端内部耗时。`EXPLAIN (ANALYZE, TIMING OFF)` 的
    Execution Time —— 与 PKS 进程内直调可比的那层。

    注意 EXPLAIN ANALYZE 自带 instrumentation 开销，理论上会略微高估；
    用 `TIMING OFF` 关掉逐算子计时后已很接近裸执行，残余开销在报告里注明。"""
    cur.execute(
        f"EXPLAIN (ANALYZE, TIMING OFF, SUMMARY ON, BUFFERS OFF) EXECUTE {stmt} (%s, %s)",
        params,
    )
    exec_ms = None
    for row in cur.fetchall():
        line = row[0]
        if "Execution Time:" in line:
            exec_ms = float(line.split("Execution Time:")[1].split("ms")[0].strip())
    if exec_ms is None:
        raise RuntimeError("EXPLAIN 输出里没找到 Execution Time")
    return exec_ms / 1000.0, None  # 转秒


def plan_text(cur, table, cfg, vec):
    """取该形态下的计划文本，确认 planner 实际选了什么。

    不验就宣称走 Index Scan 是不可接受的 —— 20K 行的小表完全可能被
    planner 判成 Seq Scan 更划算。计划文本必须进报告，可被人复核。
    这里用**字面量**向量（而非子查询），否则 plan 里会混进取向量用的 Seq Scan。"""
    cur.execute("SET enable_seqscan = on")
    cur.execute(f"SET hnsw.ef_search = {cfg['ef_search']}")
    cur.execute("SET hnsw.iterative_scan = %s", (cfg["scan"],))
    cur.execute(
        f"EXPLAIN SELECT id FROM {table} WHERE cat = 3 "
        f"ORDER BY embedding <=> '{vec}'::vector LIMIT {K}"
    )
    rows = cur.fetchall()
    return " / ".join(
        ln.strip() for ln in (r[0].strip() for r in rows) if "Scan" in ln or "Sort" in ln
    )


# ---------------------------------------------------------------- bench 主体
def bench(conn, args):
    cur = conn.cursor()
    queries = gen_queries(args.nq, args.dim)
    print(
        f"[bench] N={args.n} DIM={args.dim} K={K} NQ={args.nq} "
        f"(已由 setup 载入 {args.n} 行)"
    )

    for table, cfg in TABLES.items():
        print(f"\n=========== {table}  (m={cfg['m']}, ef_construction={cfg['ef_construction']}) ===========")
        cur.execute(f"SET hnsw.ef_search = {cfg['ef_search']}")

        # ---- gold：强制 Seq Scan 的精确解（Recall 分母，也是延迟对照） ----
        cur.execute("SET enable_indexscan = off")
        cur.execute("SET enable_bitmapscan = off")
        cur.execute("SET enable_indexonlyscan = off")
        cur.execute(
            f"PREPARE gold_{table} AS SELECT id FROM {table} "
            f"WHERE cat = $2 ORDER BY embedding <=> $1::vector LIMIT {K}"
        )
        gold_ids, gold_t = [], []
        for vec, cat in queries:
            dt, ids = run_e2e(cur, f"gold_{table}", (vec, cat))
            gold_ids.append(set(ids))
            gold_t.append(dt)
        a, p50, p95 = pct(gold_t)
        print(f"[gold seqscan]              e2e avg={a:9.1f}µs p50={p50:9.0f}µs p95={p95:9.0f}µs")

        cur.execute("SET enable_indexscan = on")
        cur.execute("SET enable_bitmapscan = on")
        cur.execute("SET enable_indexonlyscan = on")

        for mode in SCAN_MODES:
            cfg_scan = dict(cfg, scan=mode)
            # GUC 可能不受支持（老版本 pgvector 无 iterative_scan）：
            # 明确跳过该形态并如实打印，而不是静默吞掉——静默吞会让某一档
            # 悄悄退化成另一档复读，这正是 PKS 侧 bench 已踩过的坑。
            try:
                cur.execute("SET hnsw.iterative_scan = %s", (mode,))
            except Exception as e:
                conn.rollback()
                print(f"  [skip] hnsw.iterative_scan={mode} 不被支持：{str(e)[:90]}")
                continue
            # PREPARE 名必须带 mode：两轮循环同名会抛 DuplicatePreparedStatement。
            stmt = f"q_{table}_{mode}"
            pt = plan_text(cur, table, cfg_scan, queries[0][0])
            cur.execute(
                f"PREPARE {stmt} AS SELECT id FROM {table} "
                f"WHERE cat = $2 ORDER BY embedding <=> $1::vector LIMIT {K}"
            )

            warm = 50
            for vec, cat in queries[:warm]:
                run_e2e(cur, stmt, (vec, cat))

            e2e_t, srv_t, recalls, counts = [], [], [], []
            for (vec, cat), g in zip(queries, gold_ids):
                dt, ids = run_e2e(cur, stmt, (vec, cat))
                e2e_t.append(dt)
                recalls.append(len(set(ids) & g) / K)
                counts.append(len(ids))
                st, _ = run_server(cur, stmt, (vec, cat))
                srv_t.append(st)

            ea, ep50, ep95 = pct(e2e_t)
            sa, sp50, sp95 = pct(srv_t)
            mean_recall = statistics.fmean(recalls)
            min_rows = min(counts)
            # 返回行数不足 K 的比例：带 filter 时 PG 的默认形态可能少给行，
            # 这与 PKS post-filter「承诺 K 行」不是同一个语义契约。
            short = sum(1 for c in counts if c < K) / len(counts)
            print(
                f"[{mode:14}] e2e    avg={ea:9.1f}µs p50={ep50:9.0f}µs p95={ep95:9.0f}µs\n"
                f"{'':17}server avg={sa:9.1f}µs p50={sp50:9.0f}µs p95={sp95:9.0f}µs\n"
                f"{'':17}recall@{K}={mean_recall:.3f}  返回<K行的查询占比={short:.1%}  最少返回={min_rows}\n"
                f"{'':17}plan: {pt}"
            )
        print(f"  (seqscan gold p50 = {p50:.0f}µs e2e —— 各形态的加速倍数以此为基准)")
    cur.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--setup", action="store_true")
    ap.add_argument("--bench", action="store_true")
    ap.add_argument("--n", type=int, default=N)
    ap.add_argument("--dim", type=int, default=DIM)
    ap.add_argument("--nq", type=int, default=NQ)
    args = ap.parse_args()
    if not (args.setup or args.bench):
        ap.error("至少给 --setup 或 --bench")

    conn = psycopg2.connect(**DSN, connect_timeout=10)
    conn.autocommit = False
    try:
        if args.setup:
            setup(conn, args)
        if args.bench:
            bench(conn, args)
    finally:
        conn.close()


if __name__ == "__main__":
    main()
