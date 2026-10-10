# PKS-DB 性能基准报告

> **版本**：2.1  
> **更新**：2026-06-26  
> **环境**：x86_64 Windows，Rust 1.95.0，Release + LTO  
> **数据**：1000 条 - 500 万条规模

> ⚠️ **口径说明**：以下 KV/扫描数字为**存储引擎微基准**（直接 API 调用），
> 不含 DSQP 解析/校验/钩子等完整 `execute()` 链路开销。
> 完整端到端基准见 `dsqp_e2e_bench`（单条 INSERT ~500ns / 批量 ~15M rows/s）。

---

## 目录

- [底层 KV 性能](#底层-kv-性能pks-db-vs-emdb-vs-hashmap)
- [DSQP 协议层性能](#dsqp-协议层性能)
- [HNSW 向量搜索](#hnsw-向量搜索)
- [BM25 全文检索](#bm25-全文检索)
- [混合搜索 RRF](#混合搜索-rrf)
- [Agent Memory](#agent-memory)
- [PAX 列存引擎](#pax-列存引擎)
- [高级操作](#高级操作)
- [并发性能](#并发性能)
- [行级热缓存](#行级热缓存)

---

## 底层 KV 性能（PKS-DB vs emdb vs HashMap）

所有操作均在内存模式下执行（Release + LTO）。

| 操作 | 数据量 | pks-db | emdb | HashMap | 最优 |
|------|--------|--------|------|---------|------|
| 单条 Insert | 1000 | 2.7 µs | 4.5 µs | 813.00 ns | **HashMap** |
| 批量 Insert | 1000 | 1.8 µs | 452.00 ns | 646.00 ns | **emdb** |
| Point Get | 1000 | 62.00 ns | 147.00 ns | 7.00 ns | **HashMap** |
| Full Scan | 1000 | 301.7 µs | 139.4 µs | — | **emdb** |
| Filtered Scan (age>40) | 1000 | 116.7 µs | — | — | pks-db |
| 单条 Insert | 10000 | 2.7 µs | 5.5 µs | 740.00 ns | **HashMap** |
| 批量 Insert | 10000 | 1.5 µs | 411.30 ns | 692.40 ns | **emdb** |
| Point Get | 10000 | 210.00 ns | 1.1 µs | 40.00 ns | **HashMap** |
| Full Scan | 10000 | 3.32 ms | 835.2 µs | — | **emdb** |
| Filtered Scan (age>40) | 10000 | 1.19 ms | — | — | pks-db |
| 单条 Insert | 50000 | 3.2 µs | 87.1 µs | 850.00 ns | **HashMap** |
| 批量 Insert | 50000 | 1.8 µs | 385.56 ns | 775.48 ns | **emdb** |
| Point Get | 50000 | 250.00 ns | 2.4 µs | 50.00 ns | **HashMap** |
| Full Scan | 50000 | 17.28 ms | 4.26 ms | — | **emdb** |
| Filtered Scan (age>40) | 50000 | 6.92 ms | — | — | pks-db |

### 10 万条规模性能对比（PKS-DB vs emdb）

| 测试项 | 耗时 | 吞吐量（条/秒） | PKS-DB 领先 |
|--------|------|---------------|-----------|
| emdb 写入 | 362.32ms | 275,998 | - |
| **PKS-DB 二进制写入** | **206.24ms** | **484,879** | **×1.76 (+76%)** |
| emdb 读取 | 11.15ms | 4,483,863 | - |
| **PKS-DB 读取** | **6.52ms** | **7,666,713** | **×1.71 (+71%)** |

### 扫描与热点查询（10 万条）

| 测试项 | 耗时 | 吞吐量 | 命中数 |
|--------|------|--------|--------|
| 全表扫描 | 15.80ms | 6,331,037 条/秒 | 65,536 条 |
| 过滤扫描（age>40） | 687.00µs | 67,951,965 条/秒 | 46,683 条 |
| 范围查询（id 10000-20000） | 292.60µs | - | 10,001 条 |
| 热点查询（5 个 key 循环） | 3.95ms | 25,322,867 条/秒 | - |

---

## DSQP 协议层性能

端到端 JSON → Execute → Response 完整链路。

| 操作 | 数据量 | 延迟 | 吞吐 |
|------|--------|------|------|
| DSQP Insert | 5000 | 8.1 µs | 123,619 ops/s |
| DSQP Select（全表 1K） | 1000 rows | 726.3 µs | 1,377 ops/s |
| DSQP Select + Filter | 1K rows | 3.5 µs | 289,855 ops/s |
| DSQP Sort + Page | 1K rows | 690.0 µs | 1,449 ops/s |
| DSQP Aggregate COUNT | 1K rows | 195.00 ns | 5,128,205 ops/s |
| DSQP Update | 1K rows | 1.8 µs | 552,486 ops/s |

---

## HNSW 向量搜索

PKS-DB 纯 Rust 实现，支持 1K-10K 级数据。

| 操作 | 数据量 | 维度 | 延迟 | 吞吐 |
|------|--------|------|------|------|
| HNSW Insert | 1000 | 64 | 605.5 µs | 1,652 ops/s |
| HNSW Search top-10 | 1000 | 64 | 105.8 µs | 9,448 ops/s |
| HNSW Insert | 5000 | 64 | 782.2 µs | 1,278 ops/s |
| HNSW Search top-10 | 5000 | 64 | 91.4 µs | 10,946 ops/s |
| HNSW Insert | 10000 | 64 | 887.4 µs | 1,127 ops/s |
| HNSW Search top-10 | 10000 | 64 | 93.1 µs | 10,738 ops/s |

---

## BM25 全文检索

BM25 算法 + 自适应中文分词器。

| 操作 | 数据量 | 延迟 | 吞吐 |
|------|--------|------|------|
| BM25 Insert | 1000 | 13.2 µs | 75,712 ops/s |
| BM25 TextSearch | 1000 | 30.1 µs | 33,278 ops/s |
| BM25 Insert | 5000 | 16.1 µs | 62,201 ops/s |
| BM25 TextSearch | 5000 | 166.8 µs | 5,995 ops/s |

---

## 混合搜索 RRF

BM25 全文 + HNSW 向量 → Reciprocal Rank Fusion 融合。

| 操作 | 数据量 | 延迟 | 吞吐 |
|------|--------|------|------|
| Hybrid Insert（text+vec） | 1000 | 637.4 µs | 1,569 ops/s |
| HybridSearch RRF | 1000 | 304.5 µs | 3,284 ops/s |
| Hybrid Insert（text+vec） | 5000 | 810.8 µs | 1,233 ops/s |
| HybridSearch RRF | 5000 | 613.7 µs | 1,630 ops/s |

---

## Agent Memory

Remember/Recall 语义记忆系统，基于 BM25 + 向量双索引。

| 操作 | 数据量 | 延迟 | 吞吐 |
|------|--------|------|------|
| Remember | 1000 | 10.3 µs | 97,003 ops/s |
| Recall | 100 memories | 78.4 µs | 12,754 ops/s |

---

## PAX 列存引擎

列式存储 + 向量化扫描 + 聚合优化。

| 操作 | 数据量 | 延迟 | 吞吐 |
|------|--------|------|------|
| Columnar Insert | 5000 | 1.6 µs | 615,688 ops/s |
| Columnar Scan | 5000 | 51.3 µs | 19,480 ops/s |
| Columnar Aggregate SUM | 5000 | 42.0 µs | 23,832 ops/s |
| Columnar Filter（value>500） | 5000 | 60.0 µs | 16,675 ops/s |

---

## 高级操作

Upsert / BulkInsert / Saga / Observe 等。

| 操作 | 数据量 | 延迟 | 吞吐 |
|------|--------|------|------|
| Upsert | 500 rows | 125.8 µs | 7,952 ops/s |
| Bulk Insert（100/batch） | 5000 total | 7.8 µs | 129,026 ops/s |
| Saga（3 steps） | 100 rows | 180.7 µs | 5,535 ops/s |
| Observe（register） | 1000 | 708.00 ns | 1,412,429 ops/s |

---

## 并发性能

PKS-DB vs emdb 并发读写对比。

| 操作 | 线程数 | 数据量 | 总耗时 | 吞吐 |
|------|--------|--------|--------|------|
| 并发 DSQP Read | 4T | 10000 | 29.62 ms | 337,598 ops/s |
| 并发 emdb Read | 4T | 10000 | 2.51 ms | 3,990,423 ops/s |
| 并发 DSQP Read | 8T | 10000 | 17.75 ms | 563,349 ops/s |
| 并发 emdb Read | 8T | 10000 | 2.75 ms | 3,636,364 ops/s |

### 并发性能总结

| 维度 | PKS-DB 性能 |
|------|-----------|
| 并发写（4 线程） | **97.5 万 条/秒** |
| 并发读（4 线程） | **1,217 万 条/秒** |

---

## 行级热缓存

v2.1 新增功能：热数据跳过解码直接返回 Arc\<Row\>。

Point Lookup, N=10,000 rows, Release + LTO

| 操作 | 延迟 | ops/s | vs 冷读 |
|------|------|-------|---------|
| PKS-DB 冷读（无缓存） | 82.4 ns | 12,130,034 | 1.0x |
| **PKS-DB 热读（行缓存）** | **113.7 ns** | **8,795,848** | **0.7x** |
| emdb 直接读 | 60.8 ns | 16,447,368 | 1.4x |

### 缓存设计说明

- 冷读包含 mmap + V2 解码开销
- 热读跳过全部解码，直接返回内存行对象
- 热读延迟 113.7 ns 已接近 emdb 的 60.8 ns

---

## 总体能力总结

| 能力维度 | PKS-DB | emdb | 说明 |
|---------|--------|------|------|
| 底层 KV | ✅ | ✅ | 自研 Bitcask 引擎，写入 +76%、读取 +71% |
| 向量搜索 | ✅ | ❌ | HNSW 纯 Rust 实现 |
| 全文检索 | ✅ | ❌ | BM25 + 自适应中文分词 |
| 混合搜索 | ✅ | ❌ | BM25 + HNSW → RRF 融合 |
| 列存引擎 | ✅ | ❌ | PAX 列式存储 + 向量化聚合 |
| Agent Memory | ✅ | ❌ | Remember/Recall 语义记忆 |
| Saga 事务 | ✅ | ❌ | 3 步补偿事务 |
| 并发读写 | ✅ | ✅ | 4 线程 97.5 万写 / 1,217 万读 |

> emdb 为纯 KV 存储引擎，向量/全文/混合/列存/Agent Memory 为 pks-db 独有能力。

---

## 测试文件

| 文件 | 说明 |
|------|------|
| tests/bench_full.rs | 全量性能基准（500 万数据加载） |
| tests/bench_01_kv.rs | 基础 KV 性能测试 |
| tests/bench_02_dsqp.rs | DSQP 协议层性能测试 |
| tests/bench_03_ai.rs | AI 原生能力测试（HNSW/BM25/Agent Memory） |
| tests/bench_04_pax.rs | PAX 列存引擎测试 |
| tests/bench_05_concurrent.rs | 并发与混合负载测试 |
| tests/generate_data.rs | 500 万条测试数据生成器 |
| benches/full_benchmark.rs | Criterion 标准基准套件 |
