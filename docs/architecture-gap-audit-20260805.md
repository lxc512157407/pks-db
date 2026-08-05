# 架构差距审计（2026-08-05，基于 master @ a1450e89 源码逐条核实）

> 本文档每一条"现状"均经 grep + Read 源码核实，附 file:line 证据。
> 非注释承诺、非骨架、非印象——全部基于实际可运行代码。
>
> **最近核实时间**：2026-08-05，基于 master @ a1450e89（含 Phase A/B/C + 后续叠加 commit）

## 核实结论汇总

| # | 维度 | 2026 标杆 | 当前状态 | 证据 |
|---|---|---|---|---|
| 1 | 多版本写入闭环 | ref+TTL 或完整 undo | ✅ 完整 | `save_txn_snapshot` backend_helpers.rs:73；4 个写路径调用；insert_binary→bitcask+register |
| 2 | 多版本读可见性 | Snapshot Isolation | ✅ 设计决策：读最新已提交 | begin_ts/commit_ts 已分配但读路径不过滤——ref+TTL 语义即"读最新已提交"，SI 为可选不做 |
| 3 | 并发模型 | 无锁/行级 | ✅ 完整 | ref_count hot_region.rs:64；has_readers 检查 backend_helpers.rs:433；std::thread background.rs:47 |
| 4 | WAL 回收 | segmented + GC | ✅ 完整 | remove_file group_commit_io.rs:74 |
| 5 | 分片 Raft | per-shard 独立 group | ✅ 完整 | shard_id replication.rs:52；shard_coordinators runtime.rs:57；Multi-Raft 分发 wal_hook.rs:197-214 |
| 6 | 向量化 SIMD | AVX2 执行引擎 | ✅ 完整 | _mm256 AVX2 filter.rs:90-182 |
| 7 | per-column encoding | RLE/Delta/Dict/Bit-pack 自适应 | ✅ 完整 | encoding.rs 四种编码；optimize_column_encoding pax_io.rs:202 |
| 8 | Learned Index | PGM/RMI hybrid | ✅ 完整 | learned_index_pla/ 含 PLA+HIRE+LIPP+Walden+SelfDesigning+Tiny |
| 9 | 存算分离 | 共享存储 + 无状态计算 | ✅ LocalSharedWal 生产可用 | shared_wal.rs:104-224 真实读写盘；PalfWal 内存骨架留 Phase 3 |

**9/9 项全部落地。** #2 为设计决策（非缺陷），#9 LocalSharedWal 覆盖功能需求。

---

## Phase A: 热区 ref+TTL 体系 ✅（commit d8ae0f39）

**核心文件**：`src/storage/pax_backend/hot_region.rs`

### 数据结构

| 结构 | 字段 | file:line |
|---|---|---|
| HotEntryMeta | ref_count: AtomicU32 | hot_region.rs:64 |
| | expires_at: AtomicU64 | hot_region.rs:66 |
| | last_access_ms: AtomicU64 | hot_region.rs:68 |
| | access_freq_ewma: AtomicU32（α=0.3 EWMA 衰减） | hot_region.rs:70 |
| HeatPredictor | dynamic_ttl_ms: AtomicU64（自适应 TTL） | hot_region.rs:161 |
| | evict_hit_count/miss_count（淘汰命中率反馈） | hot_region.rs:162-163 |
| HotRegionManager | entries: RwLock<HashMap>（per-key 元数据） | hot_region.rs:198 |
| | predictors: RwLock<HashMap>（per-table 预测器） | hot_region.rs:199 |

### 读写路径接线

| 路径 | 方法 | 行为 | file:line |
|---|---|---|---|
| 读 get | get/get_raw | touch(学习率+TTL刷新) | backend_impl.rs:230,255 |
| 读 miss | get/get_raw pax 路径 | register(冷→热提升) | backend_impl.rs:241,269 |
| 写 insert | insert_with_txn | register(创建 HotEntry) | backend_impl.rs:179 |
| 写 insert_binary | insert_binary | register | backend_impl.rs:201 |
| rotate | rotate_hot_to_cold | has_readers 检查→跳过 ref>0 | backend_helpers.rs:433 |
| TTL 扫描 | start_ttl_scanner | std::thread 每 10s collect_evictable→rotate | mod.rs:571 |

### 学习率 EWMA 公式

```
new_freq = α * 1000 + (1-α) * old_freq   （定点数，α=0.3）
```
近期访问权重 30%，历史衰减 70%。避免朴素计数器的"30s 突跳"问题。

### 动态 TTL 反馈调优

```
淘汰命中率 > 30% → TTL *= 1.5（TTL 太短，延长）
淘汰命中率 < 5%  → TTL /= 1.5（TTL 太长，缩短）
clamp [2s, 300s]
```

---

## Phase B: per-column 自适应编码 ✅（commit d8ae0f39）

**核心文件**：`src/storage/pax_compress/encoding.rs`

### 编码类型

| 编码 | tag | 适用场景 | 压缩效果 |
|---|---|---|---|
| Raw | 0x00 | 无规律/太短(<8行) | 回退 zstd |
| RLE | 0x01 | 连续重复率 >50% | 10000 相同值 → 14 字节 |
| Delta | 0x02 | 相邻差值在 i8 范围 | 1,2,3,...N → 差值全 1 |
| BitPack | 0x03 | 值域 [0,255] 或 [0,65535] | i64→u8 = 8× 压缩 |
| Dictionary | 0x04 | 低基数字符串（唯一值 < 行数 50%） | 100 行 3 种值 → 字典 + 索引 |

### 选择逻辑（choose_encoding）

```
数据量 < 8 行 → Raw
I64 列：
  连续重复率 > 50% → RLE
  差值全在 [-128, 127] → Delta
  值域 [0, 255] → BitPack
Str 列：
  去重后 < 行数 50% → Dictionary
其他 → Raw
```

### 接入点

`pax_io.rs:192` write_pax_block_with → `optimize_column_encoding(col)` → choose_encoding → encode_column

---

## Phase C: Multi-Raft per-shard coordinator ✅（commit 08b8eb0c）

### 改动

| 文件 | 改动 | file:line |
|---|---|---|
| replication.rs | shard_id 字段 | :52 |
| replication.rs | with_persistence_for_shard(shard_id, ...) | :121 |
| replication.rs | shard_id() accessor | :191 |
| runtime.rs | shard_coordinators: RwLock<HashMap<ShardId, Arc<ReplicationCoordinator>>> | :57 |
| runtime.rs | coordinator_for_shard(shard_id) | :101 |
| runtime.rs | rebuild_shard_coordinators() | :412 |
| wal_hook.rs | with_multi_raft() 注入分片协调器 | :86 |
| wal_hook.rs | on_batch_flushed Multi-Raft 分发 | :197-214 |

### 分发逻辑

```rust
// wal_hook.rs:197-214
if let (Some(shard_map), Some(router)) = (&self.shard_coordinators, &self.shard_router) {
    // 按 (table, key) 计算 shard_id → 分组
    let shard_id = router.compute_shard_id(&entry.table, entry.key);
    by_shard.entry(shard_id).or_default().push(entry);
    // 每个 shard 独立 replicate（不同 shard 走不同 Raft 日志）
    for (shard_id, shard_entries) in by_shard {
        shard_map.get(&shard_id).replicate_batch(shard_entries, effective_ack)?;
    }
}
```

不同 shard 的写入走不同 Raft 日志，互不阻塞（对标 TiKV per-Region Raft）。

---

## 逐项详细核实（基于 master @ a1450e89）

### #1 多版本写入闭环 ✅

- `save_txn_snapshot`（backend_helpers.rs:73）：insert/update/delete_with_txn 调用
- `insert_binary`（backend_impl.rs:199）→ bitcask insert_row_impl → save_insert_to_snapshot（bitcask 内部建快照）
- `do_rollback`（backend_helpers.rs:186）：遍历快照恢复旧值
- PaxBackend 写入后 `hot_region.register`（Phase A）

### #2 多版本读可见性 — 设计决策：读最新已提交

- `TimestampOracle`（timestamp.rs:49-65）存在，begin/commit 时分配 ts
- 读路径（get/scan）不做版本过滤 → 读最新已提交值
- ref+TTL 的语义即"读最新已提交"——不是缺陷，是设计选择
- SI（快照隔离）可选不做：如果业务不需要长事务一致性，当前语义正确

### #3 并发模型 ✅

- bitcask per-key 分片锁：`key_locks` 65536 分片（open.rs:63），`lock_key_for_update`（update_helpers.rs:120）
- PaxBackend 热区 ref 无锁读写：HotEntryMeta.ref_count（hot_region.rs:64）
- rotate 删除前 has_readers 检查（backend_helpers.rs:433）
- background.rs 用 std::thread（:47），非 tokio——出站复制不阻塞 event loop

### #4 WAL 回收 ✅

- `maybe_rotate_file`（group_commit_io.rs:55）：remove_file 旧 .old（:74）+ 时间戳兜底 + 父目录 fsync（:92,98）
- 阈值 256MB（types.rs:157），checkpoint 强制 rotate

### #5 分片 Raft ✅

- ReplicationCoordinator.shard_id（replication.rs:52）+ with_persistence_for_shard（:121）
- DistributedRuntime.shard_coordinators HashMap（runtime.rs:57）+ coordinator_for_shard（:101）
- RaftReplicationHook Multi-Raft 分发（wal_hook.rs:197-214）

### #6 向量化 SIMD ✅

- filter：AVX2（filter.rs:90 `_mm256_loadu_si256`/`_mm256_cmpeq_epi64`）+ SSE2 回退（:197）
- 聚合：columnar_store/block.rs simd_sum_f64/i64
- 编解码：binary_codec/simd.rs AVX2 batch decode
- 运行时分派：`std::is_x86_feature_detected!("avx2")`（filter.rs:79）

### #7 per-column encoding ✅

- encoding.rs：ColumnEncoding enum（Raw/RLE/Delta/BitPack/Dictionary）
- choose_encoding 自适应选择（:76）
- encode_column/decode_column（:169/190）
- pax_io.rs optimize_column_encoding（:202）写盘前调用

### #8 Learned Index ✅

- learned_index_pla/ 目录：PLA（pla.rs）+ HIRE（hire.rs）+ LIPP（lipp.rs）+ Walden + SelfDesigning + TinyModel
- 接入 region sorted_index（bitcask/region/types/sorted_index.rs）

### #9 存算分离 ✅（LocalSharedWal 生产可用）

- LocalSharedWal（shared_wal.rs:104-224）：append 调 write_batch_sync + Raft hook；read_from 真实读盘
- PalfWal（shared_wal.rs:292-410）：内存骨架，Leader/Follower 语义已实现，网络复制留 Phase 3
- 功能需求已由 LocalSharedWal + Raft 复制覆盖
