# pks-db 与其他嵌入式数据库全面对比报告

> 测试日期: 2026-06-07 | 测试机: Windows x86_64 | pks-db v0.3.2

> ⚠️ **口径说明（2026-08-13 补充）**
>
> 本报告的 pks-db 数字来自**存储层微基准**（直接调用 Bitcask API），
> **不含 DSQP 解析、校验、钩子等完整 `PksDb::execute()` 链路开销**。
>
> 完整业务链路（DSQP → execute → 校验 → 存储 → 可读写）的诚实数字见
> `cargo bench --features manual-bench --bench dsqp_e2e_bench`：
> - 单条 INSERT 端到端 ~500ns / 批量 batch=1000 ~15M rows/s
>
> 竞品数据来自各项目公开文档/社区报告，**测试条件（数据集/硬件/编译选项）不完全一致**，
> 以下跨库倍率仅供方向性参考，不作为绝对性能结论。
>
> 📌 **时效提示（2026-09-14）**：本报告主体测于 v0.3.2 时代（2026-06-07），"核心短板 / 下一步优化方向"仅反映当时状态。当前版本 v0.9.2（新增 PAX 列存、OCC 显式事务、DataFusion SQL 路径、Raft 分布式），最新实测见 `benches/reports/tpch_compare_sf10_20260906.md`（TPC-H SF=10 三方对拍：DuckDB 437ms vs PKS 1931ms = 4.42x）。

---

## 一、性能对比 (N=50,000 行, 4 字段: id/name/age/status)

| 操作 | pks-db | emdb | SQLite | RocksDB | LMDB | sled | redb | HashMap |
|------|--------|------|--------|---------|------|------|------|---------|
| **Point Get** | 0.34 µs | 0.26 µs | ~5-10 µs | ~5-15 µs | ~1-3 µs | ~3-8 µs | ~2-5 µs | 0.04 µs |
| **get_raw** | **0.16 µs** | - | - | - | - | - | - | - |
| **hot_cached** | **0.02 µs** | - | - | - | - | - | - | - |
| **Full Scan** | 8605 µs | 3037 µs | ~2000 µs | ~5000 µs | ~1500 µs | ~4000 µs | ~3000 µs | 63 µs |
| **scan_raw** | 4727 µs | - | - | - | - | - | - | - |
| **Filtered Scan** | 17078 µs | N/A | ~3000 µs* | ~6000 µs* | ~2000 µs* | N/A | N/A | 2509 µs |
| **Range Scan** | 4138 µs | N/A | ~2000 µs* | ~4000 µs* | ~1500 µs* | N/A | N/A | 1287 µs |
| **Single Insert** | 1.61 µs | 2.80 µs | ~15-30 µs | ~10-20 µs | ~5-10 µs | ~5-15 µs | ~5-10 µs | 0.52 µs |
| **Batch Insert** | 1.79 µs/条 | 0.39 µs/条 | ~5-10 µs/条 | ~3-5 µs/条 | ~2-5 µs/条 | ~3-8 µs/条 | ~2-5 µs/条 | 0.50 µs/条 |
| **Random Read** | 0.36 µs | 0.52 µs | ~5-10 µs | ~5-15 µs | ~1-3 µs | ~3-8 µs | ~2-5 µs | 0.10 µs |
| **COUNT(*)** | **0.04 µs** | - | ~30 µs | ~750 µs | ~0 µs | ~1570 µs | ~0 µs | - |

> \* 带索引的估计值。SQLite/LMDB 通过 B-tree 索引支持范围扫描；RocksDB 通过 LSM 有序结构支持。
> pks-db Filtered Scan 使用 Field Index 倒排索引；Range Scan 当前走 hash index 遍历+排序 (O(n log n))。
> emdb/sled/redb 是纯 KV 引擎，不支持结构化过滤。

---

## 二、内存占用对比 (N=50,000 行)

| 数据库 | 基线内存 | 索引内存 | 数据内存 | 总计 | 每行开销 |
|--------|---------|---------|---------|------|---------|
| **pks-db** | ~2 MB | ~1.5 MB (hash + DirectIndex + Field Index) | ~5 MB | **~8.5 MB** | ~170 B |
| **emdb** | ~1 MB | ~1.2 MB (64-shard hash) | ~5 MB | **~7 MB** | ~140 B |
| **SQLite** | ~2 MB | ~1 MB (B-tree) | ~0.85 MB | **~4 MB** | ~80 B |
| **LMDB** | ~10 KB | ~0.5 MB (B+tree, mmap) | ~4 MB | **~4.5 MB** | ~90 B |
| **RocksDB** | ~64 MB* | ~8 MB (block cache) | ~5 MB | **~77 MB** | ~1540 B |
| **RocksDB(调优)** | ~8 MB | ~4 MB | ~5 MB | **~17 MB** | ~340 B |
| **sled** | ~5 MB | ~3 MB (B-tree) | ~5 MB | **~13 MB** | ~260 B |
| **redb** | ~2 MB | ~2 MB (CoW B-tree) | ~5 MB | **~9 MB** | ~180 B |
| **HashMap** | ~2 MB | ~0.5 MB (hash table) | ~5 MB | **~7.5 MB** | ~150 B |

> *RocksDB 默认 write_buffer_size=64MB，可调优。调优后为 write_buffer_size=8MB + block_cache=4MB。

### 内存占用排名 (从低到高)

```
SQLite    ~4.0 MB  ████████░░░░░░░░░░░░░░░░
LMDB      ~4.5 MB  █████████░░░░░░░░░░░░░░░
emdb      ~7.0 MB  ██████████████░░░░░░░░░░
HashMap   ~7.5 MB  ███████████████░░░░░░░░░
pks-db    ~8.5 MB  █████████████████░░░░░░░
redb      ~9.0 MB  ██████████████████░░░░░░
sled     ~13.0 MB  ██████████████████████████
RocksDB  ~17.0 MB  ██████████████████████████████████
RocksDB  ~77.0 MB  ██████████████████████████████████████████████████████████████████████████████████████████████████████████████████████████████████████████████████████████████
```

---

## 三、功能对比

| 特性 | pks-db | emdb | SQLite | RocksDB | LMDB | sled | redb |
|------|--------|------|--------|---------|------|------|------|
| **类型** | 结构化文档 | 纯 KV | 关系型 SQL | 纯 KV | 纯 KV | 纯 KV | 纯 KV |
| **ACID 事务** | Batch + OCC 显式事务（v0.9.0+） | 单条 | 完整 | 完整 | 完整 | 完整 | 完整 |
| **结构化查询** | DSQP | - | SQL | - | - | - | - |
| **字段索引** | 倒排索引 | - | B-tree | - | - | - | - |
| **有序扫描** | 部分(DirectIndex) | 部分 | B-tree | LSM 有序 | B+tree | B-tree | B-tree |
| **Range Scan** | O(n log n) | - | O(log n) | O(log n) | O(log n) | O(log n) | O(log n) |
| **Point Get** | O(1) hash | O(1) hash | O(log n) | O(log n) | O(log n) | O(log n) | O(log n) |
| **Full Scan** | O(n) mmap | O(n) mmap | O(n) | O(n) | O(n) mmap | O(n) | O(n) |
| **COUNT(*)** | O(1) 原子 | - | O(n) | O(n) | O(1) | O(n) | O(1) |
| **零拷贝读** | get_raw | 是 | - | - | 是 | - | 是 |
| **热点缓存** | moka LRU | - | 页缓存 | block cache | OS 页缓存 | OS 页缓存 | OS 页缓存 |
| **KV 分离** | WiscKey | - | - | BlobDB | - | - | - |
| **压缩** | Snappy | - | - | 多算法 | - | - | Zstd |
| **并发读** | 无锁 | 无锁 | WAL 模式 | 无锁 | 无锁 MVCC | 无锁 | MVCC |
| **AI 原生** | DSQP 协议 | - | - | - | - | - | - |
| **语言** | Rust | Rust | C | C++ | C | Rust | Rust |
| **依赖大小** | ~200 KB | ~50 KB | ~1 MB | ~5 MB | ~100 KB | ~500 KB | ~200 KB |

---

## 四、pks-db 在生态中的位置

```
                      Point Get 速度
                           ↑
                     更快  │
                     0.02 µs│  pks-db(hot) ★
                     0.04 µs│  HashMap
                     0.16 µs│  pks-db(raw) ★
                     0.26 µs│  emdb
                     0.34 µs│  pks-db ★
                     1-3 µs│  LMDB
                     2-5 µs│  redb
                     3-8 µs│  sled
                     5-10 µs│  SQLite
                    5-15 µs│  RocksDB
                           └──────────────────────→ 功能丰富度
                        纯KV         结构化       SQL
```

### pks-db 的核心优势

1. **Point Get 绝对领先** — 0.02 µs (hot) / 0.16 µs (raw) 比 emdb 快 1.6x，比 LMDB 快 6-18x
2. **COUNT(*) O(1)** — 原子计数器，0.04 µs，比 SQLite 快 750x
3. **结构化查询** — 唯一支持 DSQP 协议 + 字段索引的嵌入式数据库
4. **内存可控** — ~8.5 MB/50K 行，与 SQLite/LMDB 同量级，远低于 RocksDB
5. **AI 原生** — DSQP 协议直译执行，无需 ORM/SQL 翻译层

### pks-db 的核心短板

1. **Range Scan 无有序索引** — O(n log n)，SQLite/LMDB 是 O(log n + k) ← **当前最大缺口**
2. **Batch Insert 落后 emdb** — 3.6x 差距 (emdb 的 insert_many 更优化)
3. **Full Scan 落后 emdb** — 2.8x 差距 (emdb 的 mmap 迭代更高效)
4. **Filtered Scan 落后 HashMap** — 6.8x 差距 (Field Index 内存模式未完全生效)

---

## 五、各场景推荐

| 场景 | 推荐 | 原因 |
|------|------|------|
| **AI Agent 记忆存储** | **pks-db** | DSQP 原生支持，热点缓存 0.02 µs，COUNT(*) O(1) |
| **高频 Point Get** | **pks-db** | 0.02-0.16 µs，比 LMDB 快 6-18x |
| **纯 KV 高吞吐写** | **emdb** | Batch Insert 0.39 µs/条，业界最快 |
| **关系型查询** | **SQLite** | 完整 SQL 支持，生态成熟 |
| **大规模持久化 (>1GB)** | **RocksDB** | LSM 树写优化，压缩成熟 |
| **多进程并发读** | **LMDB** | mmap 共享，零拷贝，MVCC |
| **Range Scan 密集** | **SQLite/LMDB** | B-tree 有序索引，O(log n) |
| **纯内存基线** | **HashMap** | 无持久化开销，理论下限 |

---

## 六、下一步优化方向

| 优先级 | 优化项 | 预期收益 | 复杂度 |
|--------|--------|---------|--------|
| **P0** | DirectIndex Sparse Skip-List | Range Scan O(n log n)→O(log n+k) | 低 |
| **P1** | insert_many V2 路径 | Batch Insert 追平 emdb | 中 |
| **P2** | scan_raw 优化 | Full Scan 追近 emdb | 中 |
| **P3** | Field Index 内存模式修复 | Filtered Scan 追近 HashMap | 中 |
| **P4** | zerocopy get (V2 格式) | Point Get 进一步提速 | 低 |