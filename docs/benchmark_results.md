# PKS-DB Performance Benchmark Report
**Data**: test_data_500w.txt (5M rows, using first 1000000 rows)
**Timestamp**: 1781027213 (unix)
**CPU cores**: 32
**Build**: release (opt-level=3, LTO=true)

| # | Benchmark | Data Size | Time (ms) | Ops/sec | Details |
|---|-----------|-----------|-----------|---------|---------|
| 1 | CSV Parse (1M lines) | 1.0M | 44 | 22.7M | raw line parsing |
| 2 | ColumnBlock write 1M I64 (push) | 1.0M | 10 | 100.0M | Plain encoding |
| 3 | ColumnBlock read 1M I64 (row_count) | 1.0M | 0 | 0 | rows=1000000 |
| 4 | ColumnBlock write 1M String (push) | 1.0M | 61 | 16.4M | Plain encoding |
| 5 | ZoneMap compute (1M I64) | 1 | 75 | 13 | min/max/null_count/distinct |
| 6 | Serialize column (1M I64) | 1.0M | 1 | 1000.0M | 9000000 bytes |
| 7 | LZ4 compress (1M I64) | 1.0M | 2 | 500.0M | compressed=35627 bytes ratio=0.4% |
| 8 | LZ4 decompress (1M I64) | 1.0M | 9 | 111.1M | values=1000000 |
| 9 | Bloom insert (100K strings) | 100K | 5 | 20.0M | city field |
| 10 | Bloom query (100K lookups) | 100K | 6 | 16.7M | hits=500 |
| 11 | Bloom false positive check (100K) | 100K | 5 | 20.0M | FPR=0.0000% false_pos=0 |
| 12 | WAL append (100K ops) | 100K | 68 | 1.5M | serde_json serialization |
| 13 | FilterOpt range query (1000 blocks) | 1 | 0 | 0 | pruned=500/1000 candidates=500 rate=50.0% |
| 14 | FilterOpt equality query (1000 blocks) | 1 | 0 | 0 | candidates=1/1000 |
| 15 | FilterOpt 3-cond combined (1000 blocks) | 1 | 0 | 0 | pruning_rate=99.9% candidates=1 |
| 16 | Scalar filter (1M rows, 2 cond) | 1.0M | 129 | 7.8M | matched=0 |
| 17 | Auto-Embed single (10K) | 10K | 45 | 222.2K | dim=64, FNV-1a hash |
| 18 | Auto-Embed batch (10K) | 10K | 46 | 217.4K | dim=64, batch mode |
| 19 | DiskANN build (10K, dim=64) | 10K | 1230 | 8.1K | memory=3828.1KB compression=16.0:1 |
| 20 | DiskANN search (100 queries, k=10) | 100 | 1 | 100.0K | qps=100000 |
| 21 | DiskANN search+rerank (100 queries) | 100 | 1 | 100.0K | over_sample=3 |
| 22 | Index selection (8 sizes) | 8 | 0 | 0 | 1000->BruteForce 10000->HNSW 100000->HNSW 500000->HNSW 1000000->DiskANN 5000000->DiskANN 10000000->DiskANN 100000000->DiskANN  |

## Summary
- Total benchmark time: 1738ms (1.7s)
- Total benchmarks: 22
- Slowest: DiskANN build (10K, dim=64) (1230ms)
- Fastest: Serialize column (1M I64) (1ms)

## Module Coverage (v3.1-v3.7)
- [x] v3.1: WAL + LZ4 Compression + Parallel Scan + Dirty Bitmap
- [x] v3.2: Bloom Filter Integration
- [x] v3.3: HNSW Vector Persistence
- [x] v3.4: Auto-Embedding (DummyProvider FNV-1a)
- [x] v3.5: GraphRAG Fusion
- [x] v3.6: Pre-Filter Optimizer (4-level cascade)
- [x] v3.7: DiskANN Disk-based Vector Index (PQ+Vamana)
