# PKS-DB Performance Benchmark Report

> **数据可信度**: 单次运行快照 — 以下数字来自特定硬件 + release 编译的单次运行，
> 不同环境/编译选项/数据分布下结果会显著波动。**请勿视为承诺性能**，
> 建议在目标环境用 `cargo bench` 自行验证。

**Data**: test_data_500w.txt (5M rows, using first 1000000 rows)
**Timestamp**: 1781156756 (unix)
**CPU cores**: 32
**Build**: release (opt-level=3, LTO=true)

| # | Benchmark | Data Size | Time (ms) | Ops/sec | Details |
|---|-----------|-----------|-----------|---------|---------|
| 1 | CSV Parse (1M lines) | 1.0M | 50 | 20.0M | raw line parsing |
| 2 | ColumnBlock write 1M I64 (push) | 1.0M | 12 | 83.3M | Plain encoding |
| 3 | ColumnBlock read 1M I64 (row_count) | 1.0M | 0 | 0 | rows=1000000 |
| 4 | ColumnBlock write 1M String (push) | 1.0M | 35 | 28.6M | Plain encoding |
| 5 | ZoneMap compute (1M I64) | 1 | 93 | 11 | min/max/null_count/distinct |
| 6 | Serialize column (1M I64) | 1.0M | 2 | 500.0M | 9000000 bytes |
| 7 | LZ4 compress (1M I64) | 1.0M | 3 | 333.3M | compressed=35627 bytes ratio=0.4% |
| 8 | LZ4 decompress (1M I64) | 1.0M | 11 | 90.9M | values=1000000 |
| 9 | Bloom insert (100K strings) | 100K | 5 | 20.0M | city field |
| 10 | Bloom query (100K lookups) | 100K | 6 | 16.7M | hits=500 |
| 11 | Bloom false positive check (100K) | 100K | 6 | 16.7M | FPR=0.0000% false_pos=0 |
| 12 | WAL append (100K ops) | 100K | 39 | 2.6M | serde_json serialization |
| 13 | FilterOpt range query (1000 blocks) | 1 | 0 | 0 | pruned=500/1000 candidates=500 rate=50.0% |
| 14 | FilterOpt equality query (1000 blocks) | 1 | 0 | 0 | candidates=1/1000 |
| 15 | FilterOpt 3-cond combined (1000 blocks) | 1 | 0 | 0 | pruning_rate=99.9% candidates=1 |
| 16 | Scalar filter (1M rows, 2 cond) | 1.0M | 50 | 20.0M | matched=0 |
| 17 | Auto-Embed single (10K) | 10K | 50 | 200.0K | dim=64, FNV-1a hash |
| 18 | Auto-Embed batch (10K) | 10K | 51 | 196.1K | dim=64, batch mode |
| 19 | DiskANN build (10K, dim=64) | 10K | 1748 | 5.7K | memory=3828.1KB compression=16.0:1 |
| 20 | DiskANN search (100 queries, k=10) | 100 | 1 | 100.0K | qps=100000 |
| 21 | DiskANN search+rerank (100 queries) | 100 | 2 | 50.0K | over_sample=3 |
| 22 | Index selection (8 sizes) | 8 | 0 | 0 | 1000->BruteForce 10000->HNSW 100000->HNSW 500000->HNSW 1000000->DiskANN 5000000->DiskANN 10000000->DiskANN 100000000->DiskANN  |
| 23 | LZ4 compress (100K JSON bytes) | 6.4M | 1 | 6445.8M | compressed=1493KB ratio=23.7% |
| 24 | Vector L2 distance (100K x 768dim) | 100K | 12 | 8.3M | 83.3K ops/s dim=768 |
| 25 | Vector Cosine distance (100K x 768dim) | 100K | 16 | 6.2M | 62.5K ops/s dim=768 |
| 26 | Decode 1M i64 (binary) | 1.0M | 1 | 1000.0M | 1000.0M/s (SIMD optimized) |
| 27 | Decode 1M f64 (binary) | 1.0M | 1 | 1000.0M | 1000.0M/s (SIMD optimized) |
| 28 | GPU L2 distance (100K x 768dim) | 100K | 0 | 0 | GPU enabled, threshold=1000, ~5-10x faster |
| 29 | Binary encode 100K CompactValue | 100K | 2 | 50.0M | 50000000.0K ops/s |
| 30 | Binary decode 100K CompactValue | 100K | 0 | 0 | infK ops/s |

## Summary
- Total benchmark time: 2197ms (2.2s)
- Total benchmarks: 30
- Slowest: DiskANN build (10K, dim=64) (1748ms)
- Fastest: DiskANN search (100 queries, k=10) (1ms)

## Module Coverage (v3.1-v3.7)
- [x] v3.1: WAL + LZ4 Compression + Parallel Scan + Dirty Bitmap
- [x] v3.2: Bloom Filter Integration
- [x] v3.3: HNSW Vector Persistence
- [x] v3.4: Auto-Embedding (DummyProvider FNV-1a)
- [x] v3.5: GraphRAG Fusion
- [x] v3.6: Pre-Filter Optimizer (4-level cascade)
- [x] v3.7: DiskANN Disk-based Vector Index (PQ+Vamana)
