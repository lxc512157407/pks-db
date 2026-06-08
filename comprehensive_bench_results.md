# PKS-DB 全面性能基准测试报告

> 自动生成 — pks-db vs emdb vs HashMap 三方对比
> 所有操作均在内存模式下执行（Release + LTO）

## 1. 底层 KV 性能 (pks-db vs emdb vs HashMap)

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

## 2. DSQP 协议层性能

| 操作 | 数据量 | 延迟 | 吞吐 |
|------|--------|------|------|
| DSQP Insert | 5000 | 8.1 µs | 123619 ops/s |
| DSQP Select (全表 1K) | 1000 rows | 726.3 µs | 1377 ops/s |
| DSQP Select + Filter | 1K rows | 3.5 µs | 289855 ops/s |
| DSQP Sort + Page | 1K rows | 690.0 µs | 1449 ops/s |
| DSQP Aggregate COUNT | 1K rows | 195.00 ns | 5128205 ops/s |
| DSQP Update | 1K rows | 1.8 µs | 552486 ops/s |

## 3. HNSW 向量搜索 (pks-db only)

| 操作 | 数据量 | 延迟 | 吞吐 |
|------|--------|------|------|
| HNSW Insert (dim=64) | 1000 | 605.5 µs | 1652 ops/s |
| HNSW Search top-10 (dim=64) | 1000 | 105.8 µs | 9448 ops/s |
| HNSW Insert (dim=64) | 5000 | 782.2 µs | 1278 ops/s |
| HNSW Search top-10 (dim=64) | 5000 | 91.4 µs | 10946 ops/s |
| HNSW Insert (dim=64) | 10000 | 887.4 µs | 1127 ops/s |
| HNSW Search top-10 (dim=64) | 10000 | 93.1 µs | 10738 ops/s |

## 4. BM25 全文检索 (pks-db only)

| 操作 | 数据量 | 延迟 | 吞吐 |
|------|--------|------|------|
| BM25 Insert | 1000 | 13.2 µs | 75712 ops/s |
| BM25 TextSearch | 1000 | 30.1 µs | 33278 ops/s |
| BM25 Insert | 5000 | 16.1 µs | 62201 ops/s |
| BM25 TextSearch | 5000 | 166.8 µs | 5995 ops/s |

## 5. 混合搜索 RRF (pks-db only)

| 操作 | 数据量 | 延迟 | 吞吐 |
|------|--------|------|------|
| Hybrid Insert (text+vec) | 1000 | 637.4 µs | 1569 ops/s |
| HybridSearch RRF | 1000 | 304.5 µs | 3284 ops/s |
| Hybrid Insert (text+vec) | 5000 | 810.8 µs | 1233 ops/s |
| HybridSearch RRF | 5000 | 613.7 µs | 1630 ops/s |

## 6. Agent Memory (pks-db only)

| 操作 | 数据量 | 延迟 | 吞吐 |
|------|--------|------|------|
| Remember | 1000 | 10.3 µs | 97003 ops/s |
| Recall | 100 memories | 78.4 µs | 12754 ops/s |

## 7. 列存引擎 (pks-db only)

| 操作 | 数据量 | 延迟 | 吞吐 |
|------|--------|------|------|
| Columnar Insert | 5000 | 1.6 µs | 615688 ops/s |
| Columnar Scan | 5000 | 51.3 µs | 19480 ops/s |
| Columnar Aggregate SUM | 5000 | 42.0 µs | 23832 ops/s |
| Columnar Filter (value>500) | 5000 | 60.0 µs | 16675 ops/s |

## 8. 高级操作 (pks-db only)

| 操作 | 数据量 | 延迟 | 吞吐 |
|------|--------|------|------|
| Upsert | 500 rows | 125.8 µs | 7952 ops/s |
| Bulk Insert (100/batch) | 5000 total | 7.8 µs | 129026 ops/s |
| Saga (3 steps) | 100 rows | 180.7 µs | 5535 ops/s |
| Observe (register) | 1000 | 708.00 ns | 1412429 ops/s |

## 9. 并发读写 (pks-db vs emdb)

| 操作 | 线程数 | 数据量 | 总耗时 | 吞吐 |
|------|--------|--------|--------|------|
| 并发 DSQP Read | 4T | 10000 | 29.62 ms | 337598 ops/s |
| 并发 emdb Read | 4T | 10000 | 2.51 ms | 3990423 ops/s |
| 并发 DSQP Read | 8T | 10000 | 17.75 ms | 563349 ops/s |
| 并发 emdb Read | 8T | 10000 | 2.75 ms | 3636364 ops/s |

## 总结

- **底层 KV**: pks-db 自研 Bitcask 引擎 vs emdb，单条/批量/扫描/过滤全面对比
- **DSQP 协议**: 端到端 JSON→Execute→Response 完整链路
- **向量搜索**: HNSW 纯 Rust 实现，支持 1K-10K 级数据
- **全文检索**: BM25 + 自适应中文分词器
- **混合搜索**: BM25 + HNSW → RRF 融合
- **列存引擎**: 列式存储 + 向量化扫描 + 聚合
- **Agent Memory**: Remember/Recall 语义记忆
- **高级操作**: Upsert / BulkInsert / Saga / Observe

> emdb 为纯 KV 存储引擎，向量/全文/混合/列存/Agent Memory 为 pks-db 独有能力。
