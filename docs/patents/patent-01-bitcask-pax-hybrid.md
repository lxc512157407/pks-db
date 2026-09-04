# 专利技术交底书：Bitcask 行缓冲与 PAX 列存热冷双向混合存储系统

> **⚠️ 先有技术调查声明**：本文件的先有技术分析基于公开文献和领域知识，**未经过 Google Patents / CNIPA / USPTO 的独立数据库检索验证**。提交专利申请前，必须委托专利代理机构进行专业的专利数据库检索（FTO 检索），以确认本发明的真实新颖性。

---

## 发明名称

**一种 Bitcask 行缓冲与 PAX 列存热冷双向混合存储系统及数据旋转方法**

---

## 项目背景介绍

### 2.1 现有技术的缺陷

现有数据库存储引擎通常采用**单一存储格式**：

- **纯行存**（如 MySQL InnoDB）：点查快，但分析型扫描存在大量不必要的列 I/O。
- **纯列存**（如 MonetDB、ClickHouse）：分析扫描快，但单行点查和频繁小写入存在物化开销。
- **LSM-Tree 分层**（如 RocksDB、WiredTiger）：写放大和 compaction 停顿问题突出。

在 AI 原生数据库场景下，工作负载呈现**双模混合特征**：
- **写入侧**：大量小行插入（Agent Memory、事件日志、CDC 捕获），要求追加写快、立即可读。
- **读取侧**：混合点查（key lookup）+ 扫描（过滤+投影+向量检索），要求按列裁剪、延迟物化。

单一格式无法同时优化两端。行业内的 "hot/cold tiering" 通常指**介质分层**（SSD → HDD → 对象存储），而非**存储格式分层**（行存 vs 列存）。将两种格式统一在同一引擎内、实现双向自动升降级，目前无成熟先例。

### 2.2 先有技术对比（待独立验证）

| 先有技术 | 年份/来源 | 关键特征 | 与本发明差异 |
|---------|----------|---------|-------------|
| Bitcask（Riak） | Basho, 2011 | 纯 log-structured hash table，append-only，无合并 | 仅行写，无列存，无 promotion/demotion |
| PAX 列存 | Ailamaki et al., SIGMOD 2001 | 按列物理存储，延迟物化 | 纯列存，无行缓冲热区，写入需旋转 |
| WiredTiger (MongoDB) | MongoDB, 2014+ | B-Tree 页级存储 + LSM 变体 | 行存/列存分离在不同引擎，非统一引擎内混合 |
| Dostoevsky | VLDB 2018 | LSM + 两级 tiering | 仅 LSM 内部 tiering，无 Bitcask + PAX 组合 |
| SAP HANA 热冷数据 | SAP, 2012+ | 行存 + 列存混合，但基于页级温度 | 热冷区分辨在页级，非 key-level；无自动双向 promotion/demotion |

**本发明关键差异**：在**同一个存储引擎实例**内，以 **per-key** 粒度维护热区元数据（引用计数 + TTL + EWMA 学习率），热数据保留在 Bitcask 行缓冲区（追加写、立即可读），冷数据异步旋转成 PAX 列块（扫描快、零拷贝）。读路径优先命中热区，miss 再穿透列存；写路径在 WAL 落盘瞬间即注册热区。热区与冷区之间是**双向对称**的——TTL 到期且无引用则降级冷区，冷区被读取一次则升迁回热区。

---

## 项目实施过程

### 3.1 技术方案总览

本发明涉及一种**统一引擎内的双格式混合存储系统**，核心思想是：

- **L0 热区 = Bitcask 行缓冲区**：写入先落 bitcask region（append-before-index），实现追加写快、立即可读、崩溃恢复原子性。
- **L1 冷区 = PAX 列存**：后台观察 sealed region 热度，冷区异步旋转成 PaxBlock 列块（一次性转置，~20µs），磁盘上只保留列格式。
- **热区↔冷区双向对称**：
  - **降级（HOT → COLD）**：TTL 到期 + 引用计数归零 → 后台 TTL 扫描线程淘汰到列存。
  - **升迁（COLD → HOT）**：冷区被读取一次 → 产生引用 → 立即搬回热区内存，下次直接命中。

### 3.2 核心数据结构与算法

#### 3.2.1 HotEntryMeta — per-key 热区元数据

每个 key 在热区管理器中维护一个 `HotEntryMeta`，包含：

- `ref_count`（AtomicU32）：reader 持有时 +1，释放时 -1。>0 时不可淘汰。
- `expires_at`（AtomicU64）：TTL 过期时间戳（epoch ms）。
- `last_access_ms`（AtomicU64）：最后访问时间。
- `access_freq_ewma`（AtomicU32）：EWMA（指数加权移动平均）访问频率，定点数存储 `freq * 1000`，衰减系数 α=0.3。

EWMA 更新公式（定点运算，避免浮点）：
```
new_freq_milli = ALPHA_MILLI + (1000 - ALPHA_MILLI) * old_freq_milli / 1000
```

#### 3.2.2 HeatPredictor — per-table 学习率预测器

每个表一个 `HeatPredictor`，动态调整 TTL 窗口：

- 维护 `table_freq_ewma`（表级 EWMA 频率）。
- 维护 `dynamic_ttl_ms`（动态 TTL，默认 10s，范围 2s~300s）。
- 基于淘汰命中率反馈调优：每 50 次淘汰事件检查一次，若淘汰后被再次读取比例 >30%，说明 TTL 太短，延长 1.5 倍；若 <5%，说明 TTL 太长，缩短 1.5 倍。

#### 3.2.3 HotRegionManager — 热区管理器

per-backend 单例，维护 `HashMap<String, HotEntryMeta>`（key=`table\0key`）和 `HashMap<String, HeatPredictor>`。

关键方法：
- `register(table, key)`：写入或冷→热升迁时调用，创建带预测 TTL 的新条目。
- `acquire(table, key)`：reader 读路径开始时调用，ref_count +1。
- `release(table, key)`：reader 读路径结束时调用，ref_count -1（saturating_sub）。
- `touch(table, key)`：每次命中刷新 EWMA + TTL + last_access。
- `try_remove_if_no_readers(table, key)`：**TOCTOU 安全删除**，在同一把写锁内检查 ref_count==0 并移除，消除读-删竞态。
- `collect_evictable()`：后台 TTL 扫描线程调用，返回所有 `ref==0 && expired` 的 `(table, key)` 列表。

### 3.3 写入路径：WAL 级热区注册

传统设计的热区注册在 `PaxBackend` 深处的每个 `insert/update/delete` 内部，读路径需穿透好几层才能判断是否命中热区。

本发明将热区注册提升到 **after_wal 钩子挂载点**（和 WAL 攒批钩子同级）：

1. 请求通过 SM9 认证 + 权限闸门。
2. 写入 WAL（GroupCommitWal 或 bitcask region append-before-index）。
3. **after_wal 钩子触发**：`HotRegionHook` 调用 `hot_region.register(table, key)`。
   - 此时数据已持久化（durability 达成）。
   - 数据尚未被 apply 覆盖（因为节点 apply 在 after_wal 之后）。
   - 读路径在 after_wal 之后、节点 apply 之前即可直接命中热区内存，**不穿透到 PaxBackend 引擎层**。

这种"写入瞬间注册"的时机，比传统"apply 后再注册"缩短了至少一个状态机 apply 周期，对高并发点查场景的首次读延迟改善显著。

### 3.4 读路径：热区优先 + 冷区延迟物化

```
读请求到达
    │
    ▼
热区查找 (HotRegionManager::acquire)
    │
    ├── hit → 读 bitcask region（行格式，零拷贝 mmap）
    │         ref_count +1，touch EWMA
    │
    └── miss → 查 PaxTable key_index → 定位 block + offset
               │
               ▼
           仅读取目标列（ColumnBlock）
               │
               ▼
           ZoneMap 跳过不匹配块
               │
               ▼
           延迟物化组装行
```

关键优化：
- **列裁剪**：读路径只取目标列，不读无关列。
- **ZoneMap 跳过**：每列 Block 维护 min/max，扫描时跳过值域不匹配的块。
- **过滤+投影组合扫描**（`scan_filtered_projected`）：WHERE 过滤命中的行只组装投影列，不读无关列。

### 3.5 崩溃恢复与持久化

- **bitcask region 本身就是 WAL**（log-structured）：`regions.append` 写数据文件先于 `index.replace` 更新内存索引，append-before-index 即原子性。
- **单节点 = 分布式特例**：单节点模式不做 Raft 复制，但 WAL 路径完全一致（bitcask data file 即 WAL）。
- **热区元数据内存丢失**：崩溃后 `HotRegionManager` 清空，但 bitcask 数据仍在。后续查询通过 `ensure_block_hot` / `promote_block` 逐步重建热区元数据，不影响正确性，只影响重建期间的读延迟。

---

## 项目进展展示

### 4.1 已落地代码锚点

| 组件 | 文件 | 行号 | 状态 |
|------|------|------|------|
| `PaxBackend` 双层结构 | `src/storage/pax_backend/mod.rs` | 170-176 | ✅ 已落地 |
| `HotEntryMeta`（ref+TTL+EWMA） | `src/storage/pax_backend/hot_region.rs` | 62-157 | ✅ 已落地 |
| `HeatPredictor`（学习率预测） | `src/storage/pax_backend/hot_region.rs` | 167-286 | ✅ 已落地 |
| `HotRegionManager`（管理器） | `src/storage/pax_backend/hot_region.rs` | 303-460 | ✅ 已落地 |
| `try_remove_if_no_readers`（TOCTOU 修复） | `src/storage/pax_backend/hot_region.rs` | 404-413 | ✅ 已落地 |
| `start_ttl_scanner`（后台淘汰线程） | `src/storage/pax_backend/mod.rs` | 600-647 | ✅ 已落地 |
| `after_wal` 钩子挂载点接入 | `src/hooks/adapters/hot_region.rs` | — | ✅ 已落地 |
| `rotate_hot_to_cold`（旋转方法） | `src/storage/pax_backend/mod.rs` | — | ✅ 已落地 |
| bitcask L0 热区写入 | `src/storage/bitcask/engine/` | — | ✅ 已落地 |
| PaxBlock 列块零拷贝 | `src/storage/pax_backend/pax_blocks.rs` | — | ✅ 已落地 |
| `insert_many_typed`（列式 typed 批量写入） | `src/storage/pax_backend/mod.rs` | 785-825 | ✅ 已落地 |

### 4.2 可运行演示

多形态演示中包含嵌入式磁盘持久化模式，直接触发 Bitcask + PAX 混合路径：

```sh
cargo run --bin demo_multi_form --features "distributed,crypto-gm"
```

输出包含：
```
┌─ 形态 2/5：嵌入式（磁盘持久化）── ✅ 通过
```

该模式下 `PksDbBuilder::persistent(path)` 构建 `PaxBackend`，写入先落 bitcask L0，后台自动旋转到 PAX 列存 L1。

### 4.3 性能特征（源码级推断，未做独立基准测试）

| 操作 | 热区命中 | 冷区穿透 | 说明 |
|------|---------|---------|------|
| 单行点查 | ~µs 级 mmap 读 | ~µs 级 key_index 定位 + 单列读取 | 热区无锁读（ArcSwap mmap），冷区只读目标列 |
| 批量插入 1024 行 | ~20µs 行缓冲追加 | ~20µs 旋转成列（一次性转置） | 旋转在后台完成，写路径不等待 |
| 全表扫描 | N/A | 只读投影列 + ZoneMap 跳过 | 延迟物化，过滤后只组装可见列 |

### 4.4 架构图

```
┌─────────────────────────────────────────────────────────────┐
│                    统一 PksHook 管道                          │
│  REQ → ACCESS → GATE → WAL → after_wal(热区注册) → 节点 → RSP │
└─────────────────────────────────────────────────────────────┘
                           │
                           ▼
┌─────────────────────────────────────────────────────────────┐
│              PaxBackend 双层存储                              │
│  ┌─────────────┐    ┌──────────────────────────────────┐   │
│  │ L0 热区      │    │ L1 冷区                           │   │
│  │ Bitcask      │    │ PAX 列存                           │   │
│  │ 行缓冲区     │    │ PaxBlock 列块                      │   │
│  │             │    │                                  │   │
│  │ append-only │◄───│ 旋转（row→column，~20µs）          │   │
│  │ mmap 无锁读 │    │ 零拷贝：内存=磁盘=传输布局           │   │
│  │             │───►│ 升迁（读一次即回热区）              │   │
│  └─────────────┘    └──────────────────────────────────┘   │
│         ▲                       ▲                            │
│         │                       │                            │
│     HotRegionManager        TieredStore / BlockPersistence  │
│     (ref+TTL+EWMA)         (LocalFile/ObjectStore/Remote)  │
└─────────────────────────────────────────────────────────────┘
```

**图 1**：Bitcask + PAX 热冷双向混合存储系统架构图

---

## 权利要求（草案，供专利代理人深挖）

### 独立权利要求 1

一种统一引擎内的双格式混合存储系统，其特征在于，包括：

- **行存热区**：采用 log-structured append-only 行缓冲区，写入先落盘再更新内存索引，实现原子性写入和立即可读；
- **列存冷区**：采用 PAX 列块格式，数据按列物理连续存储，支持列裁剪和延迟物化；
- **per-key 热区元数据管理器**：为每个 key 维护引用计数、TTL 过期时间戳和 EWMA 访问频率；
- **双向升降级控制器**：
  - 降级：当 key 的引用计数为零且 TTL 过期时，将行存数据异步旋转为列存格式；
  - 升迁：当冷区 key 被读取命中时，将该 key 迁回行存热区；
- **WAL 级热区注册钩子**：在 WAL 持久化完成后、状态机 apply 前的挂载点触发热区注册，使写入数据在 apply 前即可被读路径命中。

### 从属权利要求 2-5（草案）

2. 根据权利要求 1，其特征在于，所述 per-key 热区元数据还包括 per-table 学习率预测器，基于淘汰事件命中率反馈动态调整 TTL 窗口。
3. 根据权利要求 1，其特征在于，所述行存热区采用 mmap 无锁读取，写路径通过 ArcSwap 实现读写不阻塞。
4. 根据权利要求 1，其特征在于，所述列存冷区的 PaxBlock 内存布局、磁盘布局和传输布局三者的字节序列完全一致，实现零拷贝序列化。
5. 根据权利要求 1，其特征在于，所述双向升降级控制器在同一个写锁内检查引用计数并执行删除，消除读-删 TOCTOU 竞态。

---

*本交底书基于 PKS-DB 项目源码和架构文档整理，代码锚点已标注。提交前需补 Google Patents / CNIPA 独立验证。*
