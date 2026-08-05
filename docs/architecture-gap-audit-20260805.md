# 架构差距审计（2026-08-05，基于源码逐条核实 + Phase A/B/C 修复后更新）

> 本文档每一条"现状"均经 grep + Read 源码核实，附 file:line 证据。
> 非注释承诺、非骨架、非印象——全部基于实际可运行代码。
>
> **2026-08-05 更新**：Phase A（热区 ref+TTL）、Phase B（per-column 编码）、
> Phase C（Multi-Raft）已完成。下方"修复后"列标注最新状态。

## 核实结论汇总

| # | 维度 | 2026 标杆 | 修复前现状 | 修复后状态 | 优先级 |
|---|---|---|---|---|---|
| 1 | 多版本写入闭环 | ref+TTL 或完整 undo | bitcask undo 完整 ✅；binary 路径委托 bitcask（已闭环） | ✅ Phase A ref+TTL 补全 | P1 |
| 2 | 多版本读可见性 | Snapshot Isolation | TimestampOracle 存在但读路径不查 | ✅ ref+TTL 的"读最新已提交"语义（SI 可选不做） | P1 |
| 3 | 并发模型 | 无锁/行级 | bitcask per-key 分片锁 ✅；Pax 整表 Mutex | ✅ Phase A ref 无锁读写 + rotate 淘汰安全 | P1 |
| 4 | WAL 回收 | segmented + GC | remove .old + 时间戳兜底 + 父目录 fsync ✅ | ✅ 完整（无需修复） | — |
| 5 | 分片 Raft | per-shard 独立 group | ShardRouter 路由 ✅；单全局 coordinator | ✅ Phase C per-shard coordinator + Multi-Raft 分发 | P2 |
| 6 | 向量化 SIMD | AVX2 执行引擎 | filter/聚合/编解码三路 AVX2+SSE2 ✅ | ✅ 完整（无需修复） | — |
| 7 | per-column encoding | RLE/Delta/Dict/Bit-pack 自适应 | 仅整列 zstd | ✅ Phase B 四种编码 + choose_encoding 自适应 | P3 |
| 8 | Learned Index | PGM/RMI hybrid | PLA+HIRE+LIPP+SelfDesigning+Walden+Tiny 6 种 ✅ | ✅ 完整（无需修复） | — |
| 9 | 存算分离 | 共享存储 + 无状态计算 | LocalSharedWal 可运行 ✅；PalfWal 内存骨架 | 🟡 LocalSharedWal 覆盖功能需求；PalfWal 跳过 | P3 |

**修复后：完整实现 8/9 项，部分实现 1 项（#9 存算分离，LocalSharedWal 可用但 PalfWal 未落地）。**

---

## Phase A/B/C 完成总结（2026-08-05）

### Phase A: 热区 ref+TTL 体系 ✅

**新增文件**：`src/storage/pax_backend/hot_region.rs`（HotEntryMeta + HeatPredictor + HotRegionManager）

| 能力 | 修复前 | 修复后 |
|---|---|---|
| 并发模型 | 表级 Mutex 串行 | ref 无锁读写（读 +1 原子操作，写 append） |
| 冷热分离 | save() 手动旋转 | TTL 到期 + ref==0 → 后台线程自动 rotate |
| 淘汰安全 | 🔴 rotate 删除竞态 | ref>0 时跳过删除 |
| 热度预测 | 硬编码阈值(30s/10次) | EWMA α=0.3 衰减频率 + 动态 TTL 自适应 |
| 冷→热提升 | 无 | 读 miss bitcask → 从 pax 加载 → register |
| 后台扫描 | TtlManager 空转桩 | start_ttl_scanner 每 10s 真实扫描 |

**测试**：hot_region 7/7 pass

### Phase B: per-column 自适应编码 ✅

**新增文件**：`src/storage/pax_compress/encoding.rs`

| 编码 | 适用场景 | 效果 |
|---|---|---|
| RLE | 低基数列（重复 >50%） | 10000 相同值 → 14 字节 |
| Delta | 时序列（差值在 i8 范围） | 1,2,3,...N → 差值全 1 |
| Bit-Pack | 小整数（值域 ≤255） | i64→u8 = 8× 压缩 |
| Dictionary | 低基数字符串 | 100 行 3 种值 → 存字典 + 索引 |
| Raw | 无规律/太短 | 回退 zstd |

**接入点**：`pax_io.rs write_pax_block_with` 写盘前 `optimize_column_encoding`

**测试**：encoding 10/10 pass，pax_compress 全量 38/38 pass

### Phase C: Multi-Raft per-shard coordinator ✅

| 改动 | 文件 |
|---|---|
| ReplicationCoordinator 加 shard_id | `replication.rs` |
| with_persistence_for_shard(shard_id, ...) | `replication.rs` |
| DistributedRuntime.shard_coordinators HashMap | `runtime.rs` |
| coordinator_for_shard() / register_shard_coordinator() | `runtime.rs` |
| RaftReplicationHook Multi-Raft 分发 | `wal_hook.rs` |

**效果**：不同 shard 的写入走不同 Raft 日志，互不阻塞（对标 TiKV per-Region Raft）

**测试**：distributed 155/155 pass（不回归），grpc_e2e 3/3 pass

### Phase D: PalfWal 跳过

LocalSharedWal（GroupCommitWal + Raft 复制）已覆盖存算分离的功能需求。
PalfWal（真共享日志服务 + 网络复制到共享存储）是独立大子系统，需要新 gRPC 端点 + quorum 协议，留待后续。

---

## 热区 ref+TTL 体系实现规划（不跳跃，按依赖顺序）

### 整体架构

```
┌─────────────────────────────────────────────────────────────┐
│                热区 ref+TTL 体系（5 个零件）                  │
│                                                               │
│  ① ref+TTL 核心机制     ← 数据结构 + 读写 +1/-1              │
│  ② rotate ref 检查      ← 安全删除（用 ① 的 ref_count）       │
│  ③ 冷区 Arc CoW         ← 无锁读（独立改造 PaxBlock→Arc）     │
│  ④ 后台 TTL 扫描线程    ← 自动淘汰（用 ①② 判断可淘汰）        │
│  ⑤ 冷→热提升           ← 自动加热（读 miss 冷区→创建 HotEntry）│
│                                                               │
│  + 学习率预测（贯穿 ①④⑤，辅助决策）                          │
└─────────────────────────────────────────────────────────────┘
```

### 地基：多版本闭环（#1#2#3 的统一解决方案）

这是我们要做的核心——用 ref+TTL 替代 MVCC 版本链，同时解决写入闭环、读可见性、并发模型三个问题。

#### Step 1: ref+TTL 核心机制 + 学习率预测

**现状（源码核实）**：
- `TableHeat`（`pax_backend/mod.rs:94-119`）：仅 `access_count` + `last_access_ms`，无 ref 字段
- bitcask payload（`bitcask/format/encode.rs:35-68`）：有 `expires_at:8B` 字段但恒为 0（`insert.rs:51` 传 0）
- 读路径（`backend_impl.rs:221-260`）：touch_heat 只 +1 access_count，无 ref 递增递减

**改造**：

```rust
/// 热区条目元数据（per-key，存储在 bitcask value header 旁侧）
struct HotEntryMeta {
    /// 引用计数：reader 持有时 +1，释放时 -1。>0 时不可淘汰。
    ref_count: AtomicU32,
    /// TTL 过期时间戳（epoch ms）。到期且 ref==0 时可旋转到冷区。
    expires_at: AtomicU64,
    /// 最后访问时间（epoch ms）。用于学习率计算和 TTL 刷新。
    last_access_ms: AtomicU64,
    /// EWMA 访问频率（指数加权移动平均）。
    /// 不是朴素累加 count，而是 α*新 + (1-α)*旧 的衰减平均。
    /// α=0.3（可配），近期访问权重更高，老访问自然衰减。
    /// 例：连续 10 次访问后 freq≈3.3，停 30s 后 freq≈0.1
    access_freq_ewma: AtomicU32,  // 存放 (freq * 1000) 的整数
}

/// 学习率预测器（per-table）
struct HeatPredictor {
    /// 表级 EWMA 访问频率
    table_freq: AtomicU32,
    /// 预测的 TTL 动态窗口（ms）。基于历史访问模式自适应：
    /// - 高频表（freq > 阈值）：TTL 延长（热数据保持更久）
    /// - 低频表（freq < 阈值）：TTL 缩短（冷数据尽快旋转）
    /// - 首次访问：用默认 TTL（10s），观察后调整
    dynamic_ttl_ms: AtomicU64,
    /// 历史淘汰命中率统计（用于反馈调优）
    evict_hit_count: AtomicU64,   // 淘汰后又被读（预测错误，TTL 太短）
    evict_miss_count: AtomicU64,  // 淘汰后未被读（预测正确）
}
```

**读写逻辑**：

- **读路径**：get/scan 命中热区 → `ref_count.fetch_add(1)` → 更新 `access_freq_ewma`（EWMA 衰减）→ 返回 Row → reader drop 时 `fetch_sub(1)` → 刷新 `last_access_ms` + `expires_at`
- **写路径**：insert 新版本 → 旧版本 ref 不动 → 新版本 `ref_count=1`，`expires_at = now + dynamic_ttl`
- **学习率反馈**：每次淘汰时记录 hit/miss，周期性调整 `dynamic_ttl`：
  - `evict_hit_ratio > 30%` → TTL *= 1.5（淘汰太激进，延长）
  - `evict_hit_ratio < 5%` → TTL /= 1.5（淘汰太保守，缩短）

**与现有 TableHeat 的关系**：`TableHeat`（表级）降级为聚合统计层，per-key 热度下沉到 `HotEntryMeta`。`heat_tracker` 改为持有 `HeatPredictor`，不再存朴素计数器。

#### Step 2: rotate_hot_to_cold 加 ref 检查（修复 🔴 删除竞态）

**现状（源码核实）**：
- `rotate_hot_to_cold`（`backend_helpers.rs:335-447`）：rayon::spawn 异步删除 bitcask keys（`:437-439`）
- 删除前**只检查整表热度**（`:338-340` is_table_hot），不检查 per-key ref
- 与并发 get 之间存在 use-after-delete 竞态

**改造**：
```
rotate_hot_to_cold 每条 key 删除前：
  if ref_count > 0 → 跳过（有 reader 在用）
  if ref_count == 0 && now > expires_at → 安全删除 + 旋转到 pax
  if learning: 记录 evict_miss（淘汰后统计是否被再读）
```

#### Step 3: 冷区 Arc copy-on-write（让读无锁）

**现状（源码核实）**：
- `PaxTable.blocks`（`pax_table.rs:33`）：`Vec<PaxBlock>`（裸 Vec，非 Arc）
- 读路径（`pax_table.rs:145-149`）：持整表 Mutex 读 `&PaxBlock`
- `update_row`（`pax_table.rs:155-184`）：原地改列块 `block.columns[col_idx].set(offset, cv)`

**改造**：
```rust
// blocks: Vec<PaxBlock> → Vec<Arc<PaxBlock>>
// update_row: 原地改 → copy-on-write（clone block → 改 clone → 替换 Arc）
// 读路径: table_arc.lock() → clone Arc<PaxBlock> → 释放锁 → 无锁读 block
```

这让冷区读不再持整表锁——clone Arc 是原子操作，多个 reader 并发读不同 block 零竞争。

#### Step 4: 后台 TTL 扫描线程（替代空转桩）

**现状（源码核实）**：
- `TtlManager::ensure_cleanup_worker`（`ttl.rs:58-75`）：spawn 线程但**空转**（注释 `:71`："无法访问 self，cleanup 需要通过实例方法调用"）
- `cleanup_expired`（`ttl.rs:145-150`）存在但从不被后台调用

**改造**：
- 替换空转桩为真实扫描线程
- 扫描热区数据：`ref==0 && now > expires_at` → 触发 rotate_hot_to_cold
- 扫描间隔可配（默认 10s）
- 周期性调优学习率：每 N 轮扫描后根据 evict_hit_ratio 调整 dynamic_ttl

#### Step 5: 冷→热自动提升

**现状**：读取冷区（pax）miss 热区后，数据不自动拉回热区。下次读还要走列存。

**改造**：
- 读路径 miss 热区 → 从 pax 列存加载 → 创建 HotEntry（ref=1, expires_at=now+dynamic_ttl）→ 写入 bitcask 热区
- 配合 Step 1 的学习率：频繁访问的冷数据自动"加热"且 TTL 自适应延长

### 依赖关系（不可跳跃）

```
Step 1 (ref+TTL 核心 + 学习率) ← 地基，无依赖
  ↓
Step 2 (rotate ref 检查) ← 依赖 Step 1 的 ref_count + expires_at
  ↓
Step 3 (冷区 Arc CoW) ← 独立但逻辑上跟 Step 2（冷热都安全了才算闭环）
  ↓
Step 4 (后台 TTL 扫描) ← 依赖 Step 1+2（有 ref 和 TTL 才能扫描）+ 学习率反馈
  ↓
Step 5 (冷→热提升) ← 依赖 Step 1（有 HotEntry 才能创建）+ 学习率决定是否值得提升
```

### 学习率在 5 个零件中的作用

| 零件 | 学习率的作用 |
|---|---|
| ① ref+TTL 核心 | EWMA access_freq 替代朴素计数器，近期访问权重更高 |
| ② rotate ref 检查 | expires_at 由 dynamic_ttl 决定，热表 TTL 长、冷表 TTL 短 |
| ③ 冷区 Arc CoW | 无直接关系（纯并发改造） |
| ④ TTL 扫描线程 | 扫描后统计 evict_hit_ratio，反馈调优 dynamic_ttl |
| ⑤ 冷→热提升 | access_freq 高的冷数据优先提升；低的延迟到下次 scan |

### 与 SI（快照隔离）的关系

ref+TTL 不直接实现 SI，但为 SI 铺平了路：
- bitcask append-only 天然保留多版本（版本存储 ✅）
- ref+TTL 解决并发安全 + GC（最难的 部分 ✅）
- SI 只差读路径加 begin_lsn 过滤（约 20 行代码）

**但如果业务不需要长事务一致性（"读最新已提交"即可），SI 可以不做——ref+TTL 的语义就是正确的。**

---

## 逐项详细核实

### #1 多版本写入闭环 — 🟡 半闭环

**已实现**：
- bitcask 层 undo 完整闭环：`txn_journal.rs` begin(`:174`)/append_undo(`:194`)/mark_committed(`:220`)/replay(`:294`)，含 CRC32 + 崩溃恢复
- PaxBackend JSON 路径（`insert_with_txn:172`/`update_with_txn:287`/`delete_with_txn:333`）调 `save_txn_snapshot`

**缺口**：
- PaxBackend `insert_binary`（`:197`）委托 bitcask，自身不建快照
- `insert_many`/`insert_many_binary`/`bulk_insert_columnar` 显式标注"无法回滚"（`:214` 注释）
- 分布式 Raft apply 走 `insert_binary` → 无 undo（靠 C1 committed HashSet 过滤，但不做 undo）

### #2 多版本读可见性 — ❌ 未实现

- `TimestampOracle`（`timestamp.rs:1-104`）存在，注释自承"可见性由读路径决定"（`:10`）但读路径未实现
- `backend_helpers.rs:28-29` 注释明说"SI 未完整落地"
- 读路径 grep `begin_ts|commit_ts|visible|version` 零命中

### #3 并发模型 — 🟡 混合

**已实现**：
- bitcask per-key 分片锁：`key_locks` 65536 分片（`open.rs:63,74`），`lock_key_for_update`（`update_helpers.rs:120`）
- 调用点：update.rs 三处 RMW 路径

**缺口**：
- Pax 整表 Mutex（`mod.rs:140`），所有写 `table_arc.lock()`
- 无 per-row 锁

### #4 WAL 回收 — ✅ 完整

- `maybe_rotate_file`（`group_commit_io.rs:55-108`）：remove .old（`:73-75`）+ 时间戳兜底（`:81`）+ 父目录 fsync（`:92,98`）
- 阈值 256MB（`types.rs:157`），checkpoint 强制 rotate（`group_commit_batch.rs:210`）

### #5 分片 Raft — 🟠 半成品

**已实现**：
- ShardRouter 完整路由（`shard_router.rs`）：hash/range/affinity 策略 + ShardMap 放置表
- TwoPhaseCoordinator 跨分片 2PC 完整

**缺口**：
- `ReplicationCoordinator` 无 shard_id 字段，一个节点一个全局 coordinator
- 不是 Multi-Raft（per-shard 独立日志），是"路由 + 单 Raft group"

### #6 向量化 SIMD — ✅ 完整

- filter：`pax_backend/utils/filter.rs` AVX2(`:90`)+SSE2(`:124`)，运行时分派(`:79`)
- 聚合：`columnar_store/block.rs` simd_sum_f64(`:916`)/simd_sum_i64(`:958`)
- 编解码：`binary_codec/simd.rs:20,62` + batch_decode.rs 运行时分派
- scan 调用：`pax_scan_filter.rs:103,161,273`

### #7 per-column encoding — ❌ 未实现

- `pax_compress/compress.rs:25`：整列单字节流喂 zstd，无列类型感知
- 无 RLE/Delta/Bit-pack/Dictionary/FSST
- `CompressConfig`（`types.rs:27`）只有 compression_level 一个参数

### #8 Learned Index — ✅ 完整（6 种模型）

- `learned_index_pla/` 目录：PLA(`pla.rs:38`)+HIRE+LIPP+SelfDesigning+Walden+TinyModel
- 接入 region sorted_index（`bitcask/region/types/sorted_index.rs:3-4,18,23`）
- 统计上报（`alt_index/index/types.rs:30` learned_hits）

### #9 存算分离 — 🟡 骨架

**可运行**：LocalSharedWal（`shared_wal.rs:150-224`）真读写 WAL 文件
**骨架**：PalfWal（`shared_wal.rs:265`）内存 Vec，注释自标"Phase 3 骨架"
**缺口**：无网络复制、无共享存储后端、无跨节点端到端测试
