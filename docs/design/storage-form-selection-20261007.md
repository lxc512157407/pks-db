# 存储形态选型：.pax 能否承载通用数据库

> 日期：2026-10-07
> 触发：用户对「二级索引 → Change Buffer」ADR 提出战略反驳——我们必须走通用 OLTP 路线，持久化二级索引是 L1 必经项，故需要形态选型
> 约束（用户原话）：**「数据结构 v5 在开源那一刻才真正定型，现在是研发阶段，所以尚未冻结，但也不是说能轻易改变」**
> 方法：先做代码实证，再选型。所有结论标注源码位置，可复核。

---

## 〇、一句话结论

**`.pax` 单独做不了通用 OLTP，但不必换掉它——它应该扮演 LSM 里的 SSTable 角色。**

更尖锐的一句是：

> **PKS-DB 现在实质上已经是一个「没有排序、没有分层归并的 LSM」，我们付了 LSM 的成本项（compaction 已实现），却没有领取它的收益项（顺序写、有序结构、天然 tiering）。**

以及最实用的那句：

> **要让 .pax 具备大部分 OLTP 能力，`.pax` 文件格式的改动量为零——只需要确立「下刷即排序」的不变量。但正因为它是零格式破坏的语义约定，才必须在开源前定死，否则开源后极难回头。**

---

## 一、先回答那个根问题：.pax 能做通用数据库吗

这个问题必须拆成三层回答，混在一起就会得出错误结论。

### 第一层：作为 OLAP / 分析层 —— **能，而且是强项**

`.pax` v5 的资产非常扎实，方向上与 DuckDB / Snowflake 同源：

| 能力 | 实现 | 源码 |
|---|---|---|
| 列裁剪（只读目标列） | `scan_rows_projected`、`get_row_projected` | `pax_blocks/block.rs`、`pax_backend/pax_backend/...`（读路径优化轨道 ② 已做冷区点查窄化） |
| zone_map 块剪枝 | 每列 41B zone_map，`min/max` 跳过不匹配块 | `zone_map.rs`、`ColumnBlock::compute_zone_map` |
| 块级 Bloom | `FieldBloomFilters`，字符串列快速排除 | `PaxBlock::bloom` |
| 不可变块 | 块生成后只读，压缩编码稳定 | `BLOCK_SIZE=512` |
| PAX 混合布局 | 块内列式、行重组零中间分配 | `scan_rows` / `scan_rows_projected` |

这一层不用动，它是**多模态一体化的物理基础**：向量列、全文倒排、图邻接表都能以列的形式同居一个块内，这是 PG（堆表 + 插件）结构性做不到的。

### 第二层：作为通用 OLTP 主存 —— **不能，有 5 个硬缺口**

这是诚实的答案，且每个缺口都有源码证据：

| # | 缺口 | 证据 | 后果 |
|---|---|---|---|
| 1 | **块内 key 无序** | `PaxBlock::rotate_from_rows` 直接 `rows.iter().map(\|(k,_)\| *k).collect()`，无任何排序（`pax_blocks/block.rs:43-50`） | 范围查询退化为**全块扫描**；`ORDER BY` 全排序；zone_map 对 key 列**完全失效**（无聚集性） |
| 2 | **主键硬编码 `i64`** | `StorageBackend::insert(&self, table: &str, key: i64, ...)`（`backend_impl/mod.rs:70`）；`PaxBlock.keys: Vec<i64>` | UUID / 字符串 / 复合主键**全部不支持**。这是 trait 层约束，扩散面最大 |
| 3 | **无持久化二级索引** | `ShardedKeyIndex` 由块派生、纯内存重建；executor 层 GSI 零持久化 | 数据集一旦超过内存，主键索引直接失效（见已归档 ADR §2） |
| 4 | **同表写完全串行** | `tables: DashMap<String, Arc<Mutex<PaxTable>>>`（`pax_backend/mod.rs:200`）——每表一把锁 | 同一张表的写**零并发**（印证 MEMORY.md「表级写锁」条目） |
| 5 | **无 MVCC 版本链** | `timestamp_oracle: TimestampOracle` **已存在但未接线**（`pax_backend/mod.rs:216`，注释「W7: 简化 MVCC 时间戳预言机」）；`hot_region` 用 ref+TTL 替代版本链 | 无快照读、无 SI/SSI，隔离级别不可声明 |

**这五条，任何一条单拿出来都不致命；五条同时存在，就不叫通用 OLTP。**

### 第三层：作为 LSM 的 SSTable —— **能，而且比传统 KV 式 SSTable 更好**

传统 LSM（RocksDB）的 SSTable 是「排好序的 KV 对序列」。它的痛点是：
- 点查要读整条 value（读放大）
- 分析型扫描要解全部行（无列裁剪）
- 无 zone_map 之类的块级剪枝

而 PAX 格式的 SSTable 天然解决这三点：**列裁剪 + zone_map + 延迟物化**。这正是「HTAP 单内核」想要的形状——同一份 SSTable 既能服务 OLTP 点查，也能服务 OLAP 扫描。

**所以答案不是「.pax 不行所以换掉」，而是「.pax 缺的那个东西，恰恰是 LSM 能免费补给它的」。**

---

## 二、实证：PKS-DB 现在到底什么形态

这是本次调研最有价值的发现。

### 2.1 我们其实已经是 LSM

| LSM 组件 | PKS-DB 对应物 | 证据 |
|---|---|---|
| Memtable + WAL（append-only） | **L0 bitcask 行缓冲**，log-structured，`append` 先于 `index.replace`（append-before-index 即原子性） | `docs/architecture.md:160,164` |
| Flush（memtable → SSTable） | `rotate_hot_to_cold`：行缓冲 → 一次性转置成 PAX 列块 | `docs/architecture.md:161` |
| Compaction | **bitcask `compact()` 已实现**，且修过 F-1 竞态漏洞（BATCH-46，2026-09-25：compact↔前台写竞态导致恒定丢 3-5 行） | `pks-bitcask/src/bitcask/engine/mod.rs:294,303-305` |
| 冷热分层 | `TieredStore`（Hot 原始块 / Warm LZ4 压缩 / Cold 磁盘） | `tiered_store/mod.rs:6-13` |
| 块不可变 | PAX 块生成后只读，变更走 `.pax_delta` | `pax_incremental/` |

**结论：LSM 的骨架我们全都有了，只缺 LSM 的两个灵魂——「有序」和「分层归并」。**

### 2.2 但历史选型记录写的是「不选 LSM」

`docs/architecture.md:177` 原文：

> **不选什么**：B-Tree 原地更新（写放大严重）、LSM-Tree（compaction 开销大）、独立 KV 引擎当存储层。

**这条记录现在已经部分失效，理由需要修正：**

- 「compaction 开销大」作为否决 LSM 的理由，前提是「我们不必付这个开销」。但事实是：**bitcask 的 `compact()` 已经实现，开销已经付了**（甚至为它的正确性修过竞态 bug）。所以我们处在最差的组合——**付了 LSM 的成本，没拿 LSM 的收益**。
- 「不选 B-Tree 原地更新」这条依然正确，且本次选型**不推翻**它（见 §三）。

### 2.3 「有序性」缺失的连锁后果

这是全篇最关键的技术判断，值得展开：

```
现在：bitcask 按插入顺序 append → rotate 时保持插入顺序 → 块内 key 无序
```

后果链条：

1. **zone_map 对主键完全失效**。zone_map 的价值来自**聚集性**（每块的 min/max 区间窄且互斥）。key 无序 ⇒ 每块的 key 区间都逼近全局 min/max ⇒ 区间完全重叠 ⇒ 剪枝率≈0。
   > 注：zone_map 用于**非主键列**时是否有效，取决于该列的聚集性；但对「按主键范围查询」这个 OLTP 最高频的场景，当前是零收益。
2. **块内无法二分**。点查目前靠 `ShardedKeyIndex`（内存 hash → `(block, row)`）。**内存放得下时它是 O(1)，比 B+tree 还快**；但一旦数据集超过内存——**没有磁盘上的有序结构兜底，直接崩**。这正是「通用数据库」和「内存数据库」的分界线。
3. **范围查询 O(N)**。`WHERE id BETWEEN a AND b` 必须扫每一个块的每一行。
4. **ORDER BY / LIMIT n 需要全量排序**。

**反过来，只要块内 key 有序：** 二分定位、块间二分（多级可加 Index Block）、范围查询只需首尾块 + 中间全取、zone_map 复活。**这就是 B+tree 的叶子层——用 PAX 列式页面实现的叶子层。**

---

## 三、三个候选形态对比

对照三家（已知其一 – D对 MAP: *MySQL InnoDB = B+tree 索引组织表，PG = 堆表 + 二级索引，DuckDB = 不可变列块 + 周期合并*）：

| 维度 | A. B+tree 原地更新 | **B. LSM（PAX-SSTable）** | C. ART / 学习型 + checkpoint |
|---|---|---|---|
| **代表** | MySQL InnoDB | RocksDB / DuckDB(DUCKDB 侧) | Learned Index（含我们的 `alt_index`） |
| **与现有 .pax 关系** | ❌ 推翻：主存换成树页 | ✅ 直接扮演 SSTable | ⚠️ 主存另建，.pax 退化成分析副本 |
| **已有资产复用率** | ~0% | **~95%**（bitcask / PAX / compact / tiering / cell delta 全留） | ~40% |
| **OLTP 写吞吐** | 差：随机写 + 页分裂 | **最好**：追加 + 批量归并 | 好（内存写） |
| **OLTP 点查延迟** | 最好 | 良（布隆 + 分层；热数据在内存可与 A/C 持平） | 最好 |
| **范围查询** | 最好 | **良**（sorted run + 二分） | 好 |
| **数据集超内存** | 好 | **好**（本就是设计点） | ❌ 致命：内存不够即失效 |
| **compaction 代价** | 无 | 有（**已付**） | 无（周期性全量） |
| **向量 / 全文 / 图同栈** | 需另建 | **天然同栈**（列可异构） | 需另建 |
| **符合 architecture.md:177** | ✅ 保留「不选」 | ⚠️ **需修正理由**（见 §2.2） | ✅ |
| **开源前工作量** | 巨大（推翻重来） | **小**（见 §五） | 中 |

### 为什么不选 A（B+tree）

`architecture.md:177` 的「写放大严重」在 PAX 场景下**比在行存场景下更严重**——PAX 块是压缩过的列式帧，原地改一个 cell 可能触发整块重编码（这正是我们做 cell delta 要摊薄的那个开销，见 `docs/design/cell-delta-benchmark-20261007.md`）。在 PAX 上做原地更新 = 用最贵的方式做最频繁的事。

### 为什么不选 C（ART + checkpoint）

`alt_index` 的成熟度标注是 `[Partial]`，且它是**纯内存**结构。C 方案的本质是把主数据锁在内存里——这等于放弃了「数据集超内存」这个通用数据库的及格线。它适合做**内存内的加速器**（L0 索引、热 key 路由），不适合做权威主存。

### 选 B 的额外理由：它顺带解决战略目标本身

用户的核心论证是「只有通用 OLTP 也做得好，原生向量才是真突破」。B 方案是唯一让**同一份 SSTable 同时服务 OLTP 点查与 OLAP 扫描**的选项——通用查询与多模态检索共用同一份物理数据、同一条执行链路。这是「通用 × 多模态」组合牌的物理载体，不是二选一。

---

## 四、选型结论

**采用 LSM 化：让 .pax 承担 SSTable 角色（PAX-SSTable），保留 bitcask 作为 L0 / Memtable。**

具体形态：

```
写路径：  L0 bitcask (append-only, 并行无锁, 已有)
              │ 攒满/降冷
              ▼  ★ 下刷时按 key 排序  ← 唯一新增不变量
          PAX Sorted Block (.pax v5，格式零改动)
              │ 累积多层
              ▼  归并 compaction（P1，可后补）
          更大的 PAX Sorted Block

读路径：  L0 miss → ShardedKeyIndex (内存, hot path)
                  → 冷区：块间二分定位 + 块内二分 + zone_map 剪枝 + 列裁剪
```

---

## 五、关键好消息：绝大部分收益不需要改 .pax 格式

这直接回应「开源定型」的约束。**「有序性」是一个写入行为约定，不是文件格式改动。**

| 需要的能力 | 是否改 v5 帧格式 | 实现方式 |
|---|---|---|
| 块内 key 有序 | **否** | `rotate_from_rows` 前对 `rows` 按 key 排序（一行 `sort_by_key`） |
| 块内二分定位 | **否** | 读路径用 `keys.binary_search()` 替代线性扫描 |
| 块间二分（多级） | **否**（另加 Index Block 文件） | 新增旁路 `.pax.blkidx`，主机 `.pax` 不动 |
| zone_map 复活 | **否** | 排序后 min/max 自然收窄，现有代码直接生效 |
| key 布尔自理 | **否** | 有序后可为 key 列额外生成 zone_map |
| **主键支持 UUID/字符串/复合** | **否**（格式不动） | ~~改 trait 签名~~ → **代理主键**（见 §八之二，ZSet 已验证）：业务键作普通列，二级索引映射 `seq:i64` |
| MVCC 版本列 | 是（加隐含列或 delta overlay） | P1，可后补；也可复用现有 `.pax_delta` 做版本覆盖 |
| 持久化二级索引 | 新增文件格式 | P1，不影响 `.pax` |

**也就是说：除了「主键类型抽象」这一项，通往通用 OLTP 的路可以在完全不动 v5 格式的前提下走完大部分。**

> **更正（2026-10-07 补充，见 §八之二）**：上表括注「唯一必须改的」已作废。主键类型的难关不在格式而在 trait 约定，而 **RESP ZSet 已用代理主键在生产路径上证明可以零 trait 改动绕开**。故 Item 2 不再是「必须改格式」，而是「必须采用代理主键约定」——**同样是开源前必须定的语义决策，但工程成本低了一个数量级**。

---

## 六、开源前必须定死的两件事（定型窗口）

既然「开源即定型」，那么现在必须区分「可以后补的」和「错过窗口就永久锁死的」：

### ★ 必须项 1：sorted run 不变量（下刷即排序）

- **为什么必须现在定**：它虽然不改格式，但一旦开源后有一批用户数据是按插入序写的，再改成排序下刷，就意味着**新旧文件的 zone_map 语义和块序假设不一致**，需要兼容分支和迁移路径——这才是真正的噩梦。
- **成本**：极小（排序一行 + 读路径二分）。
- **性质**：把它写进 v5 的**语义契约**（"`.pax` 块内主键单调不减"），而不是仅仅写代码。

### ★ 必须项 2：主键约定（`i64` 直键 → 代理主键 + 二级索引）

- **为什么必须现在定**：`StorageBackend` trait 的 `key: i64` 一旦开源就是公开发面，届时再动 = 破坏性 major + 全生态兼容成本。**不处理，通用 OLTP 这条路永久关闭**（UUID 主键是 SaaS 的默认值）。
- ~~**成本**：大（trait 层 + 全部调用点）。~~
- **★ 成本已下修（2026-10-07，见 §八之二）**：**不必改 trait**。RESP ZSet 已在生产路径验证「代理主键」解法——业务键（字符串 member）作**普通列**，物理主键 `seq:i64` 承载顺序，两者由**二级索引**关联。与 PG 的 ctid、InnoDB 的隐藏主键同构。
- **性质**：**仍是**开源前必须定的**语义决策**（否则第一版用户表就是 i64 直键），但工程成本从「改 trait 全调用点」降到「确立代理主键约定 + 交付持久化二级索引」。
- **连带效应（重要）**：这把压力转移给了持久化二级索引——而后者本来就是 L1 门票的一部分。**两件事合并成一件。**

> 一句话：**Item 1 是「便宜但现在不做就贵」；Item 2 是「曾以为很贵，实际有一条已验证的低成本路——但不走就永远锁死 i64」。**

### 可以开源后补的（不影响格式）

- 分层归并 compaction（先在单层 sorted run 上拿 ~90% 收益）
- MVCC 版本链接线（TimestampOracle 已在）
- 持久化二级索引（**这将兑现 Change Buffer ADR 的触发条件**）
- 行级并发（hot 区 Delta + OCC，MEMORY.md 已定 5.5 人月方案）
- 主键线索变更：`i64` → 通用键（若 Item 2 已做则成本低）

---

## 七、与既有决策的闭环

### 7.1 Change Buffer：永久结案

选型 LSM 后，`docs/design/index-change-buffer-20261007.md` §4.2 的判据直接给出答案：

> 「LSM / 排序串 → Change Buffer **不成立**，因为它本身已是攒批延迟合并」

若二级索引同样以 LSM 形式持久化，它自身就已是攒批延迟合并的结构。**Change Buffer 在任何 LSM 形态下都不会再做。** 该项可从候选项中永久移除。

### 7.2 cell delta：不是被替代，而是互补

`cell delta`（读路径优化轨道 ④）在 LSM 化后**依然有价值，且位置更清晰**：

- LSM 解决的是「多次写的**归并**」，cell delta 解决的是「单次写的**增量落盘**」。
- LSM 下，`.pax_delta` 就是 **L0 与 SSTable 之间的增量层**，与 compaction 之前的脏块管理天然接轨。
- Benchmark 已证实其在稀疏更新下节省 57–99% IO（`docs/design/cell-delta-benchmark-20261007.md`），密度守卫（>20% 回退整块帧）已落地。

**两者是互补而非替代，不冲突。**

### 7.3 修正 architecture.md:177

建议将该行的 LSM 结论改为：

> **不选**：B-Tree 原地更新（PAX 压缩帧下写放大更严重）。同时必须**修正**原有的 LSM 结论：`.pax` 已定位为 LSM 的 SSTable 层，因此 compaction 是**主动选择而非回避**——其理由不再是「开销大」，而是「收益 > 开销，且该成本事实上已经沉没」。

---

## 八之二、现成轮子：RESP ZSet 的 PAX 持久化（2026-10-07 补充）

> 用户提示：「我们的 Redis 内存模式可以借鉴下，他是已经实现了可以持久化的。」
> 结论：**提示成立，且价值超出预期——它把 Item 2 从"最贵的改动"降级为"不必改 trait"。**
> 但它同时暴露了一条**借鉴边界**，这条边界比借鉴清单本身更重要。

### 8.2.1 它实现了什么

`crates/pks-resp/src/structures/`（`zset_tree.rs` + `pax_persist.rs`，plan56，2026-09-22 全落地）：

```
ZsetTree（内存，权威数据）
  chunks: Vec<Vec<(f64, Vec<u8>)>>      512/块，块内按 zset_cmp 有序，块间严格有序
            │ 整体物化 tree.flatten()
            ▼
PaxTable（PAX v5 冷副本）
  seq    : I64 , primary_key   ← 代理主键，按 zset_cmp 顺序分配（= 物理有序）
  score  : F64
  member : String              ← 真正的业务键（字符串）降级为普通列
            │ flush_table_to_file → tmp → fs::rename
            ▼
  zsetpax_<stem>_<ver>_<rows>.pax     原子替换 + 三重校验
```

对拍（@10 万成员）：`ZRANGEBYSCORE` 29µs vs Redis 135µs（**4.6x**）、`ZADD` 29µs vs 115µs（4x）、pipe16 3.1µs vs 9.9µs。

**这直接是 §四 选型结论的一个已落地、已验证实例**：「512/块块间严格有序」= sorted run，「pax v5 + zone map 剪枝」= PAX-SSTable。

### 8.2.2 ★ 借鉴清单（4 项，全是现成轮子）

| # | 可借鉴机制 | 位置 | 解决选型里的哪一项 |
|---|---|---|---|
| 1 | **代理主键（surrogate key）**：业务键（字符串 member）降级为普通列，`seq`(i64) 承载物理主键 | `pax_zset_table_new`（`pax_persist.rs:22-36`） | **解开 Item 2** —— 不改 trait 签名即可支持任意业务键（详见 8.2.3） |
| 2 | **seq 按序分配 ⇒ 物理有序**；读路径 `scan_columns_pruned` + `RangeHint{low,high}` + zone_map 剪枝 | `pax_zset_range`（`pax_persist.rs:317-360`） | Item 1 sorted run 的**已验证**实现参考价值（4.6x 实测） |
| 3 | **原子落盘协议**：`flush_table_to_file` 写 `.tmp` → `fs::rename` 替换；文件名携带 `ver`+`rows`；版本键 + `DIRTY_MARK` + 行数**三重校验**防陈旧快照 | `pax_zset_flush` / `pax_zset_try_load`（`pax_persist.rs:206-300`） | LSM SSTable 落盘直接复刻，不必新设计 |
| 4 | **轻量 MVCC**：读侧持 `Arc<ZsetTree>` 不可变快照；写侧无读者→原地单块增删，有读者在途→深拷贝换新条目 | `zset_tree.rs:1-20` 不变式说明 | 「同表写串行」的低成本缓解候选（读不阻塞写） |

### 8.2.3 ★★ Item 2 成本大幅下修（本次最重要的修正）

§六 原本判定 Item 2（主键类型抽象）是**唯一必须改动 `StorageBackend` trait 签名**因而最贵的一项。

**ZSet 证明这条路不必走。** 它与 PG（ctid + 二级索引）、InnoDB（隐藏主键）同构：

```
业务键 member:String  ──二级索引──▶  seq:i64  ──▶  PAX 行
（任意类型，甚至复合）              （代理主键，物理顺序）
```

于是：

| | 原方案 | ZSet 已验证的替代方案 |
|---|---|---|
| 改动面 | `insert(key: i64)` trait + **全部调用点** | **零**；业务键作为普通列，走二级索引 |
| 开源窗口可行性 | 存疑（扩散面未知） | **已在生产路径上跑通** |
| 代价 | — | 业务键查询多一次「二级索引 → seq」跳转（PG 同款代价，业界标准） |
| 连带要求 | — | **二级索引必须持久化**（否则重启全表重建）⇒ 与 §七.1 的 L1 持久化二级索引是同一件事 |

> **这条改写的正确耦合方向**：不再是「为通用 OLTP 去改主键类型」，而是「**用代理主键绕开主键类型限制，代价是把压力转移到持久化二级索引上**」——后者本来就是 L1 门票的一部分。两件事合并成一件。

### 8.2.4 ★ 借鉴边界（这条比清单更重要）

**ZSet 的 PAX 是「物化视图」，不是 OLTP 行存主表。** 必须看清它支付了什么：

- 每次收敛 = `tree.flatten()` **全量重建 PaxTable** + `flush_table_to_file` **全表重写**（`pax_lazy_flush`）。
- 即：**写放大是 O(N) 的**。它被接受是因为权威数据在**内存树 + bitcask region**，PAX 只是「重启免建树」的冷路径加速，丢弃无损。

**为什么 OLTP 主表不能照抄**：写入是**乱序到达**的。ZSet 能做到「seq 按序分配」是因为**内存树已经先排好序、再整体物化**——OLTP 没有这个前提，你不能要求 `INSERT` 按主键顺序到达。

⇒ **这正是 LSM 的存在理由，也是本次选型的逻辑落点**：

| | ZSet 物化 | OLTP 主表（本选型） |
|---|---|---|
| 有序从哪来 | **写前已知**（内存树已排序） | **写后整理**（compaction 事后归并） |
| 增量写入 | ❌ 全量重建 | ✅ 必须支持（cell delta / 分层归并） |
| PAX 的角色 | 冷路径加速副本 | **权威主存** |

**一句话**：ZSet 证明的是「**有序 PAX + zone_map 的范围查询能力可用且很快（4.6x）**」——这正是我们选型要的上半身。它没解决的下半身是「**增量写入**」，那部分由 cell delta 与 LSM 分层归并接力。**两者是接力，不是替代。**

### 8.2.5 一个被澄清的事实

`FieldType` 早就有 `String` / `I64` / `F64`（`pax_zset_table_new` 直接用）。说明**列层一直支持字符串键**——限制的从来不是列类型，而是「主键必须是 i64」这个**约定**。代理主键绕开的正是这个约定，而非类型系统本身。

---

## 八、代价、风险与度量门槛

### 风险

| 风险 | 说明 | 缓解 |
|---|---|---|
| 排序下刷增加 CPU | 每块 512 行排序，µs 级 | 可复用 bitcask 已有保序性（若 region 内局部有序则近似 O(n)）；实测门槛见下 |
| 归并 compaction 写放大 | LSM 固有 | 先不做多层；用现有 `IncrementalCheckpoint::should_merge_dirty`（占比触发，④ 已加）做单层合并 |
| Item 2 主键抽象扩散面 | trait + 全调用点 | 建议先做 landscaping 评估，确认调用点数量后再立项 |
| 「我们其实是 LSM」的认知冲击 | 团队可能持有旧的「我们不是 LSM」共识 | 本文档 + architecture.md 同步修订 |

### 立项前的度量门槛（拒绝拍脑袋，沿用项目纪律）

在正式投入 P0 之前，建议先测两个数字：

1. **热点假设**：典型 OLTP 负载下，「同表写串行」的真实瓶颈点（`Arc<Mutex<PaxTable>>` 的持锁时间占比）。若 < 15%，Item 排序值得优先级可下调。
2. **主键类型现实性**：当前实体定义（EntityDef）里，有多少比例的主键语义真的是整数自增？若 UUID/字符串占比 > 30%，Item 2 优先级上升。

> 这与 Change Buffer ADR 第七节的方法论一致：**先测量，后立项**。

---

## 附：本次实证的命令与文件索引

| 结论 | 位置 |
|---|---|
| 块内 key 无序 | `crates/pks-storage/src/pax_backend/pax_blocks/block.rs:43-50`（`rotate_from_rows`） |
| 主键 i64 硬约束 | `crates/pks-storage/src/pax_backend/backend_impl/mod.rs:70`（`StorageBackend::insert`） |
| 表级写锁 | `crates/pks-storage/src/pax_backend/mod.rs:200`（`tables`） |
| TimestampOracle 未接线 | `crates/pks-storage/src/pax_backend/mod.rs:216` |
| bitcask compaction 已存在 | `crates/pks-bitcask/src/bitcask/engine/mod.rs:294`（含 F-1 竞态修复 303-305） |
| 历史「不选 LSM」 | `docs/architecture.md:177` |
| L0 / 冷区分工 | `docs/architecture.md:157-168` |
| 分层缓存 | `crates/pks-storage/src/tiered_store/mod.rs:6-13` |
| Change Buffer 判据（LSM → 不成立） | `docs/design/index-change-buffer-20261007.md` §4.2 |
| cell delta IO 收益实测 | `docs/design/cell-delta-benchmark-20261007.md` |
