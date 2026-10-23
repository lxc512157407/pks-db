# Plan 42 — Ephemeral 存储模式：内存优先的组合能力

> 立项 2026-09-20。来源：用户挑战“不能说我持久化了就不能不持久化了吧”——持久化是组合能力而非绑定关系。
> 上游背景：§11.99-103 优化将 `open_memory` 从 4.99s 降至 40ms（-99.2%），但仍比 SQLite :memory: µs 级慢一个数量级。
> 本计划目标：通过 enum dispatch 实现可组合的持久化能力，让内存模式达到与 SQLite 同量级。

## 一、背景与性能基线

### 1.1 本会话性能优化链（2026-09-20 实测）

| 优化层 | 提交 | 单层收益 | 全链累计 |
|--------|------|----------|----------|
| 惰性 shard（initial_shards 64→8） | cc221520 | -36% | 3.21s |
| 临时文件改名（pksdb- → tmp-） | 6299b1dc | regions -99.7% | 675ms |
| drop 精准删除（遍历 TEMP → 按 id） | 0daff7d0 | drop -99% | **40ms** |

**最终数据**：`open_memory` 全链 40ms（v6 探针，6 轮均值）。

### 1.2 根因归因（v6→v8 逐层隔离）

- **v6**：regions 4.19s + vlog 0.95s + drop 0 = 5.14s 实测 4.99s
- **v7b**：误判 AsyncIoWorker 线程启动（实际 OnFlush 不启动）
- **v7d**：对照实验换文件名前缀（pksdb-/journal-/plain-），锁定 `OpenOptions::open` 卡 280ms/文件
- **根因**：腾讯电脑管家/Windows Defender minifilter 按 `pksdb-*` 模式同步扫描
- **v8**：拆分 VLogManager 成本，证实 drop 遍历 TEMP 目录 ~640ms

### 1.3 为什么 40ms 仍然不够

- SQLite `:memory:` 打开 µs 级（Rust 实测 Vec::new + serialize 无 I/O）
- 40ms → µs 需要去除文件 I/O 层：mmap、文件创建、目录遍历

## 二、设计思路：enum dispatch 积木哲学

### 2.1 核心原则

> **组合能力，而非固定形态**：持久化是可选模块，不是绑定关系。

- 与 PKS-DB 现有哲学同构：`HookRegistry`（13 挂载点可插拔）、Feature 按需打包（`crypto-gm`）
- 与顶级数据库实践一致：Redis（内存优先 + 可选 AOF/RDB）、RocksDB（memtable 可禁）

### 2.2 技术方案

```
现有架构不改动
├── Journal: 加 SyncPolicy::Never（不刷盘）+ ReadBackend/WriteBackend enum
│   ├── WriteBackend::File(File)  —— 现有逻辑
│   └── WriteBackend::Mem(Vec<u8>) —— 新增：append → self.0.extend()
├── VLogSegment: 同理
│   ├── WriteBackend::File(File) 
│   └── WriteBackend::Mem(Vec<u8>)
└── RegionManager: 加 open_ephemeral() 工厂方法
```

**关键设计决策**：
- 使用 **enum 而非 dyn Trait**：编译期 dispatch，零虚调用开销，符合“性能极致”要求
- `SyncPolicy` 与 backend **正交**：文件模式 × 4 种 sync policy 全保留；ephemeral 的 sync 是天然 no-op
- 读写 backend **分离**：ReadBackend（Mmap → Mem）、WriteBackend（File → Mem）

### 2.3 依赖面评估（已数过）

| 组件 | 依赖点 | 改动范围 |
|------|--------|----------|
| Journal 写侧 | `writer.file` 5 调用（write_all/sync_data/metadata/try_clone/swap） | ~80 行 |
| Journal 读侧 | `mmap_state: ArcSwap<MmapState{mmap: Mmap}>`，read_at/ensure_mmap | ~100 行 |
| VLogSegment | file.metadata/write_all/sync_data 3 点 | ~60 行 |
| RegionManager | 工厂方法选择 | ~20 行 |
| 契约测试 | append offset 语义、read_at 读回不变 | ~60 行 |

**总估算**：~320 行，纯加变体 + 工厂方法，文件路径行为零变化。

### 2.4 为什么不使用 trait dyn Dispatch

| 维度 | enum dispatch | trait object |
|------|---------------|--------------|
| 性能 | 编译期确定，零指针间接 | 虚表查找 + 动态分发 |
| 内联 | 可内联 | 难内联 |
| 代码量 | 变体增加即加分支 | 需 vtable 内存 |
| 适用场景 | 固定变体集合（ephemeral vs persistent） | 运行时插件化（HookRegistry） |

## 三、顶级数据库参照对比

### 3.1 设计事实（系统实现可考）

| 数据库 | 内存模式 | 持久化方式 | 打开延迟 | 设计哲学 |
|--------|----------|------------|----------|----------|
| **SQLite** | `:memory:` | 无 pager，VDBE 直写 RAM | µs 级 | 同一引擎，配置决定形态 |
| **Redis** | 默认内存 | 可选 AOF（everysec/always）/ RDB 快照 | ms 级 | “持久化是组合能力”最佳先例 |
| **RocksDB** | 禁 memtable + Direct I/O | WAL 必开 | 10-100ms（MANIFEST 回放） | WriteBufferManager 管内存预算 |
| **LMDB** | 无独立内存模式 | 全库 mmap | ~ms | 文件即内存映射 |
| **DuckDB** | in-memory 默认 | buffer manager 内存优先 | µs（无文件创建） | tile 化列存 + 内存优先 |
| **Umbra** | mmap + buffer manager 混合 | 逆向日志 | ms | 学术系统，MMAP* 论文 |

### 3.2 关键参照结论

1. **SQLite**：同一 VDBE，pager 层短路 → “组合能力”典范
2. **Redis**：AOF/RDB 开关控制持久化 → 与本计划“可选 backend”同构
3. **RocksDB**：memtable 可禁但 WAL 必开 → 说明“持久化语义”需显式控制
4. **DuckDB**：内存优先成为默认 → 2026 趋势：嵌入式数据库不应先考虑磁盘

### 3.3 本计划定位与形态路线图（2026-09-20 修正）

> 初版曾写"不做 Redis（分布式场景不同）/不做 RocksDB"——**表述错误**：PKS 本有分布式形态（Raft），
> 且 bitcask L0 本就是内存优先 KV、PAX+bitcask 分层本质是 LSM 变体。正确表述是路线图，不是排除项。

plan42 的 ephemeral backend 是**内存级能力的地基**，不是形态的终点：

| 目标场景 | 所需组合 | 现状 | 路线 |
|----------|----------|------|------|
| SQLite :memory: 对标 | ephemeral backend | plan42 本计划 | M1-M4 |
| Redis 场景（内存 KV 服务） | ephemeral + RESP 协议层 + 数据结构插件（Hash/List/Set/ZSet）+ TTL | bitcask L0 已是内存优先 KV；协议/数据结构/TTL 待建 | plan4x 后续 |
| RocksDB 场景（嵌入式引擎） | 嵌入形态 + 持久化 backend + 嵌入 API 打磨 | PaxBackend+bitcask 分层即 LSM 变体；五形态已含嵌入式 | 持续产品化 |

**PKS 的结构性优势**：已有 Raft 强一致复制。Redis 主从是异步复制（failover 可丢数据）；
PKS 分布式形态下的内存 KV 可做成**强一致**——这是 Redis cluster/哨兵架构做不到的。

**先例**：微软 Garnet（FASTER 内核 + RESP 协议）证明"新存储内核 + 兼容协议"路线可行且性能反超 Redis；
PKS 的 psycopg3/pgjdbc/libpq 三生态兼容是同款路线的已验证实践。

顺序逻辑：没有 µs 级纯内存 backend（plan42），Redis 形态无从谈起——地基先行，形态组合随后。

## 四、2026 前沿方向（诚实标注）

> ⚠️ 以下为**方向性判断**，非论文引用（无特定 2026 顶会论文可引）

1. **存算分离与内存分层**
   - CXL (Compute Express Link) 内存语义落地，tiered memory 成为服务器标配
   - 数据库开始区分“热数据（CXL DRAM）/温数据（NVMe）/冷数据（对象存储）”

2. **持久内存（PMEM）语义弱化**
   - DAX 文件系统在 Linux 5.15+ 成熟，但应用层仍倾向“内存优先 + 可选持久化”而非依赖 PMEM 持久语义
   - 原因：PMEM 带宽与 DRAM 仍有差距（2024 实测 2-3x），且需重新适配恢复逻辑

3. **OLAP 内存优先成为默认**
   - DuckDB 现象级增长（GitHub 30k+ ⭐）验证：嵌入式分析数据库用户默认期望全内存
   - 磁盘回退是“资源不足时的 graceful degradation”，非默认设计

4. **Serverless 冷启动 SLO**
   - Snowflake / Databricks warehouse 秒级 vs DuckDB 嵌入式 µs 级 → 两极化
   - 云原生数据库开始将“冷启动延迟”纳入 SLO（warehouse 预热 vs 立即可用）

**本计划与方向同向**：PKS-DB 的 ephemeral 模式直接服务于“立即可用”SLO，与 DuckDB 嵌入式哲学一致。

## 五、优缺点分析

### 5.1 优点

| 维度 | 说明 |
|------|------|
| **性能极致** | 无文件 I/O → µs 级打开，对标 SQLite |
| **组合能力** | 与 HookRegistry、Feature 按需打包同构，符合 PKS 架构哲学 |
| **零侵入** | enum 变体新增，文件路径行为不变，现有 1080 测试不受影响 |
| **可扩展** | 第三形态（内存 + 可选快照）在 ReadBackend/WriteBackend 各加变体即可 |
| **契约保障** | append offset 语义不变（内存偏移 = Vec 索引），read_at 读回不变 |

### 5.2 缺点/风险

| 维度 | 说明 | 缓解措施 |
|------|------|----------|
| **语义差异** | ephemeral 无 crash recovery | 显式文档 + 工厂方法命名区分（`open_ephemeral` 非 `open_memory`） |
| **代码复杂度** | 双 backend 分支 | 契约测试保障行为一致性 |
| **内存压力** | 大 value 全存 Vec | ephemeral 适用小-中 value（vlog 仍走文件） |
| **测试覆盖** | 新增路径需覆盖 | 契约测试 60 行（已估算） |

### 5.3 边界场景

- **ephemeral + 大 value**：vlog segment 仍走文件（ephemeral 的 vlog 是 Vec，不是 file），大 value 全在内存需评估 OOM 风险
- **ephemeral + 持久化切换**：不支持运行时切换（从 ephemeral 切换到磁盘模式），需重建实例

## 六、实施步骤

### 阶段 1：基础设施（PR #1）

- [ ] Journal types.rs 加 `WriteBackend` / `ReadBackend` enum
- [ ] Journal core.rs 加 `open_ephemeral()` 工厂方法
- [ ] Journal reader.rs read_at / ensure_mmap 支持 Mem 变体

### 阶段 2：VLog 适配（PR #2）

- [ ] VLogSegment 加 enum + `open_ephemeral()`
- [ ] VLogManager 适配双 backend

### 阶段 3：RegionManager 集成（PR #3）

- [ ] RegionManager 加 `open_ephemeral()` 工厂方法
- [ ] 集成测试：ephemeral 模式 append + read_at 契约

### 阶段 4：契约测试 + 回归（PR #4）

- [ ] 契约测试 60 行（append offset 语义、read_at 读回、batch 行为）
- [ ] bitcask lib 1080 测试回归
- [ ] 性能探针 v9：ephemeral vs file 对比

## 七、验收方式

### 7.1 性能验收

| 指标 | 目标 | 口径 |
|------|------|------|
| open_ephemeral 延迟 | < 1ms | v9 探针，10 轮均值 |
| 对比 file 模式 | 40ms → <1ms | 同探针对比 |

### 7.2 契约验收

- [ ] append 返回 offset 后 read_at 能读回原文（测试用例 5 组）
- [ ] append_batch 返回 batch_result.offset + len 一致
- [ ] 多 shard 并发 append 不冲突
- [ ] ephemeral 模式下 sync() 是 no-op（不报错）

### 7.3 回归验收

- [ ] bitcask lib 1080 测试全绿
- [ ] pks-engine integration 测试抽样（10 个用例）

## 八、教学价值（教案要点）

### 8.1 架构设计

- **enum dispatch vs dyn Trait**：性能优先场景的编译期 vs 运行时权衡
- **组合能力哲学**：持久化是选项而非绑定，与 HookRegistry、Feature 按需打包一脉相承

### 8.2 性能探针方法论

- **逐层归因**：v6→v8 逐层拆分（regions/vlog/drop → open/drop → 遍历 vs 精准）
- **对照实验**：v7d 文件名前缀对照（pksdb-/journal-/plain-）锁定变量
- **环境噪声**：杀软 minifilter 扫描教训（文件名模式触发同步 I/O）

### 8.3 顶级数据库设计对照

- Redis AOF/RDB 开关 → 持久化能力组合
- SQLite pager 层短路 → 同一引擎多形态
- DuckDB 内存优先 → 2026 嵌入式默认

### 8.4 错误归因教训

- v7b 误判 AsyncIoWorker 线程启动 → 实际 OnFlush 不启动线程
- v7c 误判“惰性 shard 是伪瓶颈” → 实测仍 4.19s
- 经验：逐层隔离 + 对照实验是根因定位的铁律

## 九、风险与边界

| 风险 | 概率 | 影响 | 缓解 |
|------|------|------|------|
| enum 分支遗漏边界 case | 低 | 运行时 panic | 契约测试 100% 覆盖 append/read 路径 |
| ephemeral OOM（大 value） | 中 | 进程崩溃 | 文档说明适用场景 + 阈值警告 |
| 与现有 memory 语义混淆 | 中 | 用户误用 | 工厂方法命名区分（ephemeral 非 memory） |
| 未来第三形态需重构 | 低 | 需加变体 | enum 变体扩展优于 trait object |

## 十、里程碑

| 里程碑 | 目标日期 | 验收 |
|--------|----------|------|
| M1: Journal enum + factory | 2026-09-21 | open_ephemeral 可调用 |
| M2: VLog 适配 | 2026-09-21 | vlog backend 可切换 |
| M3: Region 集成 | 2026-09-22 | 完整 ephemeral 实例可创建 |
| M4: 契约 + 回归 | 2026-09-22 | 1080 绿 + v9 性能达标 |
| M5: 文档 + 教案 | 2026-09-23 | plan42 结项 + 教案初稿 |

## 十一、实施结果（2026-09-20 完成，提前于里程碑）

> 提交 d8433cab。M1-M4 单日完成，1099/1099 全量回归绿。

### 11.1 v9 性能实测（examples/prof_v9_ephemeral_vs_memory.rs，10 轮均值）

| 层 | ephemeral | memory（tmp- 文件） | 提升 |
|---|---|---|---|
| Journal | 152.6µs | 1248.2µs | 8.2x |
| VLogManager | 164.9µs | 259.5µs | 1.6x |
| RegionManager（8 shard） | 890.8µs | 9903.2µs | 11.1x |
| **PksEngine 全链** | **1049.2µs** | **10445.7µs** | **10x，<1ms 验收线达标** |
| BitcaskBackend（含 GC/MVCC） | 3797.9µs | 13130.6µs | 3.5x |

口径：debug 构建、本机（Win，47GB）；release 数据待 M5 补测。Backend 层 2.7ms 差值
主要为 GcWorker 线程启动 + KEY_LOCK_SHARDS（65536）锁分片分配——与存储 backend 正交，
属装配固定成本，ephemeral/open_memory 同价。

### 11.2 实施中的三个设计决策（相对初稿的偏差，教案素材）

1. **弃 ReadBackend，只留 WriteBackend**：初稿设计了读写双枚举，实施时发现
   ArcSwap 存 immutable 共享与"写入即增长的可变 Vec"存在同步悖论（每次 flush 需
   O(n) clone 重发布 mmap_state 等价物）。ephemeral 读路径改为锁 writer 从 Vec
   切片（read_at/read_zero_copy/recovery_scan 三处分支），读写串行化对测试/临时
   场景完全可接受。**教训：读栈并发优化（ArcSwap 无锁）是为文件 mmap 的不可变
   性服务的；内存 Vec 天然可变，套用同一读栈反而引入伪需求。**
2. **VLog ephemeral 不轮转**：256MB 分段是为文件寻址/段管理设计的；内存单 Vec
   无段上限，轮转反而丢数据（旧 Vec 被 drop，sealed_mmaps 缓存的占位空 mmap 无
   数据）。append 轮转分支加 `!self.ephemeral` 短路。
3. **测试断言修正——全局环境断言的 flaky 陷阱**：drop_no_temp_files 原用全局
   TEMP 目录计数（before/after 相等），在 --test-threads=2 并行下被其他 open_memory
   测试的 tmp-vlog-{pid} 污染，两次全量回归均 flaky（before=2415→after=2431，16 个
   文件全是其他 PID 的）。改为架构断言：全链 is_ephemeral() 核验（region 各 shard
   journal + vlog manager），零环境依赖。**教训：断言应锚定被测系统的结构性质，
   而非共享环境的全局快照——后者在并行测试下天然竞态。**

### 11.3 契约测试清单（19 项，三层）

- journal 6：append/read 往返、batch offsets 连续、sync no-op + recovery_scan 内存解帧、
  swap_file 返 Unsupported、read_zero_copy 回调、打开延迟冒烟（<10ms）
- vlog 5：append/read 往返（分离路径）、多值 + hot_cache 两条路径、sync no-op、
  延迟冒烟、不轮转语义（segment_id 恒 0）
- engine 8：insert/get、remove tombstone、scan 全量、insert_many 批量 + 8KB value
  走 vlog 分离、flush no-op、双实例隔离、延迟冒烟、全链无文件后端架构断言

### 11.4 API 面（已落地）

```rust
Journal::open_ephemeral() -> io::Result<Journal>
VLogManager::open_ephemeral() -> io::Result<VLogManager>
RegionManager::open_ephemeral() -> io::Result<RegionManager>
PksEngine::open_ephemeral() -> EngineResult<PksEngine>
BitcaskBackend::open_ephemeral() -> PksResult<BitcaskBackend>  // 复用 open_with_engine 公共装配
Journal::is_ephemeral() / VLogManager::is_ephemeral()
journal::WriteBackend{File, Mem}（pub，供 vlog 复用）
```

### 11.5 遗留

- [ ] release 构建下 v9 复测（M5）
- [ ] ephemeral + compact 交互验证（compact 当前对 ephemeral 返 Unsupported 的
      行为面是否覆盖 GC 路径——GC compact_fn 调 engine.compact()，需确认内存
      compact 不依赖 journal 文件路径）
- [ ] 第三形态（内存 + 可选快照落盘）设计占位：WriteBackend 加 SnapshotMem 变体

## 附录 A：RESP 协议层探索性评估（Redis 形态第一步，2026-09-20）

> §3.3 路线图的第一跳。本节是立项评估材料，未写代码。

### A.1 为什么是 RESP、为什么现在

ephemeral backend（d8433cab）落地后，"Redis 场景"的三块拼图齐了两块半：

| 拼图 | 现状 | 缺口 |
|---|---|---|
| µs 级内存 KV 内核 | ✅ bitcask ephemeral（本计划） | — |
| 协议面 | ✅ 先例已验证：pgwire（PG 生态）+ DSQP（自有线协议）+ MCP（AI 生态） | RESP 未接 |
| 数据结构（Hash/ZSet/List）+ TTL | 🟡 String/KV 已有；Hash≈namespace+JSON 字段；ZSet/List/TTL 待建 | 插件化可挂 |

### A.2 组合面（全 grep 实证）

- **网络基建**：pks-pgwire 已用 tokio(net/io-util/rt/macros)——RESP 是 TCP 行协议
  （比 PG v3 简单一个量级：文本帧 `\r\n` 分隔 + `$len\r\n` 块），同栈可复用。
- **编排层模板**：pgwire 的结构（serve.rs 145 行 TCP 监听 + handlers.rs 编排 +
  encode.rs 类型映射）就是 RESP 层的骨架图纸——"成熟协议 crate + 只写 PKS 编排层"
  的既定模式（pgwire lib.rs 自述）。
- **KV 操作面**：PksEngine insert/get/remove/scan（ephemeral 契约测试 8 项实证）；
  Hash 操作可借 agent_memory.rs 的 namespace+JSON 模式（BM25 记忆检索已是先例）。
- **消费方就绪**：executor 的 agent_memory（AI 记忆）现在就用 BitcaskBackend——
  Redis 形态的第一个真实用户可能不是外部客户端，而是内部 AI 原生能力提速。

### A.3 Garnet 先例的映射

微软 Garnet = FASTER 内核 + RESP 协议 → 兼容 Redis 客户端、性能反超。
PKS 同构映射：**bitcask/PAX 内核 + RESP 协议层** → 且多一层结构性优势：
Raft 强一致复制（Redis 主从异步、failover 可丢数据）——分布式形态下的内存 KV
可以做到 Redis 做不到的强一致。

### A.4 建议切分（plan43 候选，非承诺）

1. **P1 只读冒烟**：RESP2 文本协议子集（PING/GET/SCAN）→ pks-resp crate，
   serve+handlers+encode 三文件，对齐 pgwire 骨架。验收：redis-cli 能 PING 通。
2. **P2 写路径 + 生态客户端**：SET/DEL/EXPIRE，ephemeral backend 挂载；
   验收：redis-benchmark 基线数据入账（对标 Garnet 论文口径）。
3. **P3 数据结构插件**：HSET/ZADD/LPUSH 挂 PksHook 风格插件（ZSet 走 pks-vector
   或跳表组件，复用 learned-index 经验）。
4. **P4 强一致形态**：RESP 面 + Raft 复制 = "强一致 Redis"——差异化卖点。

### A.5 风险与边界

- RESP3（RESP2 超集）与 cluster 分片协议不在首期范围——单节点形态先行。
- TTL 需要过期索引（时间轮/跳表），是数据结构里最重的一块，放 P3。
- 与现有五形态的装配关系：建议作为第六入口形态（协议入口维度），不是第六部署
  形态——同一内核、同一五形态矩阵，只是多一门"外语"。

---

**Plan 42 结束**
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-bitcask/examples/prof_ephemeral_get.rs:1`
  - `crates/pks-bitcask/examples/prof_v9_ephemeral_vs_memory.rs:1`
  - `crates/pks-bitcask/src/bitcask/engine/open_ephemeral_tests.rs:1`
- **登记册 note**：内核✅(bitcask ephemeral);RESP/数据结构/TTL待建(plan4x)
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

