# Roadmap 偏差与补充计划

> **生成时间**：2026-07-02
> **审计依据**：直接读取磁盘源码（非工具回显），对照 [roadmap.md](roadmap.md) 声明逐项核查
> **原则**：遵循项目规则"论文引用诚实标记""GPU 路径诚实原则""审计报告诚实原则"（铁律 13）
> **本文件不含时间预测**：工作量按规模分级（S/M/L/XL），按项目规则避免具体时间估计
>
> **本文件含方案 B 具体实施措施**：每个 P0/P1 给出代码层落地步骤、新增/修改文件、验收测试，供按序持续推进。

---

## 一、工作量规模说明

| 规模 | 含义 | 典型场景 |
|------|------|----------|
| **S** | 文档调整 + 简单代码标注 | 改 roadmap 措辞、加 `#[Partial]` 自标、补充 KAT |
| **M** | 单模块实质修复 | 补一个简化版 MVCC/恢复路径 |
| **L** | 新增完整子系统 | 真正实现 DBSP Z-set、PAX 持久化、SM9-CP-ABE |
| **XL** | 等同新立一个研究方向 | SVFusion 真实 GPU-Disk 协同、完整 ARIES 恢复 |

> 建议节奏：按项目规则"每周一个里程碑"，**每周只聚焦一个 L 或若干 S/M**。

---

## 二、推荐执行排序（方案 B，按依赖与风险排序）

> **总策略**：先做依赖少、风险低、收益明确的；后做跨模块、高风险、研究方向性的。
> **铁律 15（查余量）**：每项开始前先 `Get-Content <file> | Measure-Object` 确认目标文件余量。

| 序号 | 项目 | 规模 | 依赖 | 风险 | 收益 |
|------|------|------|------|------|------|
| **W1** | P3-1/P3-2/P3-3 文档维护 | S×3 | 无 | 零 | 立即消除信息误差 |
| **W2** | P2-2 HybridSearch 补测试到 Full | M | BM25 ✅ | 低 | 高频功能闭环 |
| **W3** | P2-5 SM9 G2 bug 修复（实际已完成） | S | SM9 ✅ Full | 无 | 国密合规 |
| **W4** | P0-3 PAX 持久化 | L | PAX 内存 ✅ | 中 | 消除最直接虚假声明 |
| **W5** | P1-1 DBSP Z-set 接入查询层 | L | zset_view ✅ | 中 | 论文标签合规 |
| **W6** | P1-2 FFX 列式 JOIN | L | columnar_store ✅ | 中 | 论文标签合规 |
| **W7** | P0-1 简化 MVCC（方案 C） | M | Transaction ✅ | 高（核心存储） | 修复最高危虚假声明 |
| **W8** | P1-4 Bulk Insert 独立 operation | M | DsqpOperation ✅ | 低 | DSQP 完整性 |
| **W9** | P0-4 SM4-XTS | L | SM4 ✅ | 中（密码学） | 等保合规 |
| **W10** | P2-1 self_learning 升级 Full | L | 6 模块 Partial | 低 | AI 原生能力 |
| **W11** | P0-4 SM9-CP-ABE | XL | SM9 + 研究 | 高（研究方向） | 等保合规 |
| **W12** | P0-5 SVFusion 真实 GPU-Disk | XL | Vulkan ✅ | 高（研究方向） | 论文标签合规 |
| **W13** | P0-2 完整 ARIES 恢复 | XL | WAL ✅ | 极高（崩溃恢复） | 修复高危虚假声明 |

---

## 三、P3 文档维护（W1，S 规模，立即执行）

### P3-1 私钥 zeroize 自查项过时
- **现状**：[sm9/key.rs:211](../src/crypto/sm9/key.rs#L211) `impl Drop for Sm9UserKey`、sm2/key.rs ZeroizeOnDrop 已实现
- **改动**：roadmap L125 `⬜ 私钥内存清零` → `✅ 已实现`
- **验收**：grep roadmap 无 ⬜ 私钥内存清零

### P3-2 DSQP 操作总数过时
- **现状**：[operation.rs:11](../src/protocol/operation.rs#L11) 实际数量与 roadmap "17/19" 不符
- **改动**：重新统计 DsqpOperation 枚举，更新 roadmap L703-720
- **验收**：操作数 = 枚举变体数

### P3-3 论文采纳表与代码 Partial 不一致
- **现状**：roadmap L228-326 大量 "✅ vX.x"，源码多为 `[Partial]`
- **改动**：采纳状态列后缀加 `[Partial]`/`[Full]`/`[Stub]`
- **验收**：逐行对齐 PROJECT_STATUS.md

---

## 四、P2 中度级方案 B（W2-W3, W10）

### P2-2 BM25 + HNSW + RRF 混合（W2，M 规模）

**当前状态**：BM25 算法 Full；生产 HybridSearch 路径 [text_hybrid_ops.rs:7](../src/executor/vector_ops/text_hybrid_ops.rs#L7) `[Partial]`

**实施步骤**：
1. **错误路径补全**（S）
   - 在 text_hybrid_ops.rs 补 BM25 空索引、HNSW 维度不匹配、score_threshold 越界 3 条错误路径
2. **边界测试**（S）
   - tests/text_hybrid_boundary_tests.rs：空查询、dim=0、k=0、k>向量数
3. **参数化测试**（S）
   - 用 rstest 参数化 sparse_weight/dense_weight 组合
4. **解除 Partial 标记**
   - text_hybrid_ops.rs:7 注释改为 `[Full]`，hybrid_search.rs:3 改 `[Full]`

**涉及文件**：
- 修改：`src/executor/vector_ops/text_hybrid_ops.rs`
- 修改：`src/executor/hybrid_search.rs`
- 新增：`tests/text_hybrid_boundary_tests.rs`

**验收**：
- `cargo test --test text_hybrid_boundary_tests`
- 成熟度自标 `[Full]`
- Clippy 零警告

---

### P2-5 SM9 G2 bug 修复（W3，✅ 已完成 2026-07-02）

**原定问题**：sm9/mod.rs、sign.rs、wrap.rs 自标 `[Partial]`，配对测试疑似 `#[ignore]`

**实际核查结果**：G2 bug **已在之前修复**（GM/T 0044.5-2016 标准参数对齐后），g2.rs 已自标 `[Full]`，配对测试 `#[ignore]` 已全部取消。原审计为"过时注释"而非"待修复 bug"。

**本次实际完成**：
1. 对齐过时注释：sign.rs / wrap.rs / mod.rs `[Partial]` → `[Full]`
2. 验证三套测试全绿：
   - sm9_pairing_correctness_tests **8/8 全绿**，0 ignored
   - sm9_kat_tests **8/8 全绿**，0 ignored
   - sm9_signature_coverage_tests **15/15 全绿**，0 ignored

**验收**（✅ 全部通过）：
- 配对双线性验证 e(aP, bQ) == e(abP, Q)：通过
- KAT 通过 GM/T 0044 国标向量：通过
- 剩余 `#[ignore]`（4+3 个）均因测试 `pub(crate)` 私有函数（空函数体），与 G2/配对正确性无关

---

### P2-1 self_learning 升级到 Full（W10，L 规模）

**当前状态**：[self_learning/mod.rs:1](../src/storage/vector/self_learning/mod.rs#L1)、core.rs 等 7 模块均 `[Partial]`

**实施步骤**：
1. **ESTune 升级**（M）：补贝叶斯不确定性传播公式、早停阈值 KAT
2. **SEFRQO 升级**（M）：补查询策略成本模型、反馈传播完整闭环
3. **NeurDB 漂移检测**（M）：补 ADWIN/DDM 漂移检测算法 KAT
4. **λ-Tune**（M）：补工作负载分类 + 参数推荐表
5. **Gen-DBA**（M）：补统一任务编码
6. **MAML 少样本**（M）：补模型无关元学习
7. **Lethe 防遗忘**（M）：补经验回放缓冲

**验收**：每个模块 `cargo test --lib <module>` 全绿 + 自标 `[Full]`

---

## 五、P0-3 PAX 持久化（W4，L 规模）

**当前状态**：[plugin/storage.rs:102-108](../src/plugin/storage.rs#L102-L108) `create_persistent_backend` 直接返回 Err；PAX 内存后端完整

**实施步骤**：

1. **PaxBlock 序列化**（M）
   - 在 `src/storage/pax_backend/pax_blocks.rs` 增加 `serialize_to_bytes() -> Vec<u8>`（bincode）和 `deserialize_from_bytes(&[u8]) -> PksResult<PaxBlock>`
   - 验证：单元测试 roundtrip

2. **PaxTable 持久化接口**（M）
   - 在 `src/storage/pax_backend/pax_table.rs` 增加：
     ```rust
     pub fn flush_to_disk(&self, dir: &Path) -> PksResult<()>
     pub fn load_from_disk(dir: &Path) -> PksResult<PaxTable>
     ```
   - 写入策略：每个 PaxBlock 一个文件 `block_N.bin`；manifest.json 记录 block 列表 + schema

3. **PaxBackend 持久化集成**（M）
   - 在 `src/storage/pax_backend/backend_impl.rs` 增加：
     - `open_persistent(path) -> PaxBackend`：load_from_disk
     - Drop 时自动 flush（参考 Bitcask sealed region 旋转）
   - WAL 已存在（pax_wal/manager.rs）：复用 PAX WAL 做崩溃恢复

4. **插件层接入**（S）
   - 修改 [plugin/storage.rs:102-108](../src/plugin/storage.rs#L102-L108) `create_persistent_backend`：
     ```rust
     fn create_persistent_backend(&self, path: &Path) -> PksResult<Arc<dyn StorageBackend>> {
         Ok(Arc::new(PaxBackend::open_persistent(path)?))
     }
     ```

5. **测试**（M，铁律 29）
   - 新增 `tests/pax_persistence_tests.rs`：
     - 写入数据 → flush → 重新 open → 数据可读
     - 中途 panic → WAL replay → 数据一致
   - 阶段 2：proptest 不变量（flush+load == 原数据）
   - 阶段 3：mutation testing（可选，非 protocol 模块）

**涉及文件**：
- 修改：`src/storage/pax_backend/pax_blocks.rs`（加序列化）
- 修改：`src/storage/pax_backend/pax_table.rs`（加 flush/load）
- 修改：`src/storage/pax_backend/backend_impl.rs`（加 open_persistent）
- 修改：`src/plugin/storage.rs`（解除 Err，接入真实实现）
- 新增：`tests/pax_persistence_tests.rs`

**验收**：
- `cargo test --test pax_persistence_tests` 全绿
- plugin/storage.rs 无 "不支持持久化" Err
- roadmap L722-730 PAX 持久化声明可保留 ✅

---

## 六、P1-1 DBSP Z-set 接入查询层（W5，L 规模）

**当前状态**：[materialized_view.rs:3](../src/storage/materialized_view.rs#L3) `[Stub]`；[zset_view.rs:3](../src/storage/zset_view.rs#L3) `[Partial]` "物化视图算子待接入查询层"

**实施步骤**：

1. **ZSet 查询算子**（M）
   - 在 zset_view.rs 增加：
     ```rust
     pub fn integrate(&self, delta: &ZSet<K>) -> ZSet<K>  // I → I+Δ
     pub fn differentiate(&self, other: &ZSet<K>) -> ZSet<K>  // Δ
     ```
   - 实现 DBSP 三个核心算子（zero/add/neg 已有）

2. **接入 DSQP 查询层**（M）
   - 在 executor/paper_ops/mod.rs 的 execute_query_view 改为调用 zset_view 增量计算（而非全量重算）
   - 监听 Observer 事件 → ZSet.apply_change → 增量更新

3. **降级 materialized_view.rs**（S）
   - 将 materialized_view.rs 改为 zset_view.rs 的薄包装层，或直接弃用（标记 deprecated）
   - 更新自标为 `[Full]` 或迁移到 zset_view

4. **测试**（M）
   - tests/zset_view_tests.rs：
     - 增量正确性：插入 N 行后 ZSet == 全量重算
     - 删除语义：负权重 + 归零清理
     - integrate/differentiate 互逆

**涉及文件**：
- 修改：`src/storage/zset_view.rs`
- 修改：`src/storage/materialized_view.rs`（降级或弃用）
- 修改：`src/executor/paper_ops/mod.rs`（execute_query_view）
- 新增：`tests/zset_view_tests.rs`

**验收**：
- `cargo test --test zset_view_tests` 全绿
- roadmap L319 DBSP 声明可标 `[Full]`

---

## 七、P1-2 FFX 列式 JOIN（W6，L 规模）

**当前状态**：[executor/join/mod.rs:3-6](../src/executor/join/mod.rs#L3-L6) `[Partial]`，位图预过滤 + 行式 Hash Join；[execution/ffx_engine.rs:19](../src/execution/ffx_engine.rs#L19) `[Partial]`

**实施步骤**：

1. **列式 Hash Join**（L）
   - 在 `src/executor/columnar_ops/columnar_join.rs`（已存在但 Partial）实现：
     - 从 PAX ColumnBlock 直接读取列数据
     - 构建 hash table on column（而非逐行）
     - Probe 阶段批量列式读取
   - 参考 Plan 8 Phase 2 设计

2. **FFX 位图预过滤真实生效**（M）
   - 当前 [executor/join/mod.rs](../src/executor/join/mod.rs) `extract_target_filters` 恒返回 None
   - 改为真实提取 DsqpRequest.filters 中的等值条件
   - 位图预过滤后再进列式 JOIN

3. **接入主链路**（M）
   - execute_vectorized_join 调用列式 JOIN（当 PaxBackend 可用时）
   - 行式 fallback 保留给 Bitcask 后端

4. **测试**（M）
   - tests/columnar_join_tests.rs：
     - INNER/LEFT JOIN 列式正确性
     - 大表 JOIN 性能对比行式
     - 位图预过滤选择性 KAT

**涉及文件**：
- 修改：`src/executor/columnar_ops/columnar_join.rs`
- 修改：`src/executor/join/mod.rs`（extract_target_filters 真实化）
- 修改：`src/execution/ffx_engine.rs`
- 新增：`tests/columnar_join_tests.rs`

**验收**：
- `cargo test --test columnar_join_tests` 全绿
- JOIN 模块自标 `[Full]`
- roadmap L320 FFX 声明可保留

---

## 八、P0-1 简化 MVCC（W7，方案 C，M 规模）

**当前状态**：[transaction.rs:18-22](../src/storage/pks_backend/transaction.rs#L18-L22) 仅 `snapshot: HashMap`；rollback 遍历恢复；无版本链

**说明**：完整 MVCC（版本链 + GC + SI）是 L 规模且极高风险。这里采用"方案 C：简化 MVCC"（M 规模），实现"事务级可见性"而非完整多版本。

**实施步骤**：

1. **事务表增强**（M）
   - transaction.rs 增加：
     ```rust
     pub struct Transaction {
         pub txn_id: String,
         pub status: TransactionStatus,
         pub snapshot: HashMap<String, Vec<u8>>,
         pub begin_ts: u64,           // 新增：事务开始时间戳
         pub commit_ts: Option<u64>,  // 新增：提交时间戳
     }
     ```
   - 全局 atomic counter 生成 ts

2. **活跃事务表**（M）
   - 新增 `src/storage/pks_backend/timestamp.rs`：
     ```rust
     pub struct TimestampOracle {
         counter: AtomicU64,
         active_txns: RwLock<HashSet<u64>>,  // begin_ts 集合
     }
     ```
   - 提供 `begin() -> u64`、`commit(u64)`、`min_active_ts() -> u64`

3. **简化可见性**（M）
   - 不做版本链，只做"提交时序"判断
   - 在 bitcask_backend/backend_helpers.rs 的读路径加可见性判断（基于 commit_ts 与读事务 begin_ts）
   - 写时仍 snapshot HashMap，但 commit 时记录 commit_ts

4. **测试**（M）
   - tests/mvcc_si_tests.rs：
     - 两个并发事务读一致性
     - 写读隔离：T1 写未提交，T2 读不到
     - commit 后可见

**涉及文件**：
- 修改：`src/storage/pks_backend/transaction.rs`
- 新增：`src/storage/pks_backend/timestamp.rs`
- 修改：`src/storage/bitcask_backend/backend_helpers.rs`、`backend_impl.rs`
- 修改：`src/storage/pax_backend/backend_impl.rs`
- 新增：`tests/mvcc_si_tests.rs`

**验收**：
- `cargo test --test mvcc_si_tests` 全绿
- roadmap L39 "MVCC + Saga" 可改为 "Snapshot Isolation + Saga"（更诚实）

---

## 九、P1-4 Bulk Insert 独立 operation（W8，M 规模）

**当前状态**：[operation.rs:11](../src/protocol/operation.rs#L11) 无 BulkInsert/BulkUpsert；Insert 支持 data 数组

**实施步骤**：

1. **新增枚举变体**（S）
   - operation.rs 增加 `BulkInsert`, `BulkUpsert`

2. **执行器路由**（S）
   - dispatch.rs 增加 `DsqpOperation::BulkInsert => self.execute_bulk_insert(req)?`

3. **execute_bulk_insert 实现**（M）
   - 在 executor/insert.rs 增加，复用 storage trait 的 `insert_many`
   - 批量向量索引、BM25 索引一次构建

4. **测试**（S）
   - tests/bulk_insert_tests.rs

**验收**：`cargo test --test bulk_insert_tests`

---

## 十、P0-4 SM4-XTS（W9，L 规模）

**当前状态**：全仓库零命中；SM4 核心算法 Full

**实施步骤**：

1. **新建 xts.rs**（L）
   - `src/crypto/sm4/xts.rs`：
     ```rust
     pub struct Sm4Xts { key1: Sm4Cipher, key2: Sm4Cipher }
     pub fn encrypt(&self, data: &[u8], tweak: &[u8; 16]) -> Vec<u8>
     pub fn decrypt(&self, data: &[u8], tweak: &[u8; 16]) -> Vec<u8>
     ```
   - 参考 IEEE Std 1619-2007 / NIST SP 800-38E
   - 双密钥 + tweak 加密数据单元

2. **接入 mod.rs**（S）
   - sm4/mod.rs 增加 `pub mod xts;`

3. **KAT**（M，铁律 29 阶段 2-F）
   - tests/sm4_xts_kat_tests.rs：≥2 组 IEEE 1619 测试向量

**涉及文件**：
- 新增：`src/crypto/sm4/xts.rs`
- 修改：`src/crypto/sm4/mod.rs`
- 新增：`tests/sm4_xts_kat_tests.rs`

**验收**：
- `cargo test --test sm4_xts_kat_tests`
- roadmap L27 SM4-XTS 声明可标 ✅

---

## 十一、P0-4 SM9-CP-ABE（W11，XL 规模，研究方向）

**当前状态**：零实现（CP-ABE）；SM9 核心已 Full（配对/签名/wrap 已验证）

**实施步骤**（研究方向性，需先调研）：

1. **论文调研**（M）
   - 调研 CP-ABE（Bethencourt 2007）+ SM9 结合方案
   - 记录到 docs/dbsp_zset_research.md 同级新建 docs/sm9_cp_abe_research.md
2. **设计**（M）
   - 访问结构（access tree / LSSS）
   - 属性 → 用户私钥
   - 密文 → 属性策略
3. **实现**（XL）
   - src/crypto/sm9/cp_abe/ 新模块
   - setup / keygen / encrypt / decrypt 四元组
4. **KAT**
   - 自造测试向量（无国标，需自证正确性）

**验收**：测试通过 + 第三方密码学审查

---

## 十二、P0-5 SVFusion 真实 GPU-Disk（W12，XL 规模）

**当前状态**：[svfusion/engine.rs:10-13](../src/storage/vector/sfusion/engine.rs#L10-L13) CPU 模拟；Vulkan 真实存在于 src/storage/gpu/

**实施步骤**：

1. **GPU compute shader 距离批量**（L）
   - 在 src/storage/gpu/ 新建 svfusion_shader.rs
   - 编写 distance.comp SPIR-V
   - 接入 SVFusionEngine GPU 路径

2. **SSD I/O 调度**（L）
   - Disk 路径真实异步 io_uring / IOCP（跨平台）
   - 批量预取向量块

3. **设备选择策略**（M）
   - select_device 真实化（不再是恒 CPU）
   - gpu_available / ssd_available 真实探测

4. **benchmark**（M）
   - benches/svfusion_bench.rs：单设备 vs 协同吞吐对比

**验收**：benchmark 证明 GPU/Disk 路径有实际加速

---

## 十三、P0-2 完整 ARIES 恢复（W13，XL 规模，极高风险）

**当前状态**：[wal/types.rs:24-30](../src/storage/wal/types.rs#L24-L30) 5 个 op；无事务表/脏页表/CLR/三阶段

**实施步骤**：

1. **WAL 结构增强**（L）
   - 增加：
     - WalOpType: 增加 `Begin`, `CLR`, `Compensate`
     - WalEntry: 增加 `prev_lsn`, `txn_id`
2. **事务表 + 脏页表**（L）
   - 运行时维护 active_txn_table, dirty_page_table
3. **三阶段恢复**（L）
   - Analysis：扫描 WAL 重建事务表
   - Redo：从 min_rec_lsn 重放所有 op
   - Undo：对未提交事务逆序执行 CLR
4. **Checkpoint 优化**（M）
   - Fuzzy Checkpoint（不暂停写入）
5. **崩溃恢复测试**（L）
   - tests/crash_recovery_tests.rs：
     - 模拟 mid-crash（写 WAL 一半）
     - 各种 op 组合的恢复正确性

**验收**：
- `cargo test --test crash_recovery_tests`
- 模拟断电场景数据零丢失

---

## 十四、统一验收标准（对应铁律 18 CI 强制）

每项补救完成后必须满足：

| 验收项 | 命令/方法 |
|--------|-----------|
| 编译零错误 | `cargo check --lib` |
| 测试通过 | `cargo test --lib <module>` 或对应集成测试 |
| Clippy 零警告 | `cargo clippy --all-targets -- -D warnings` |
| 文件长度合规 | `scripts/check-file-length.sh` |
| 磁盘持久化 | PowerShell `Get-Content -Raw` 直读验证（铁律 26） |
| 成熟度标记一致 | roadmap 声明 ≤ 源码自标（不能 Stub 写成 Full） |
| KAT（仅 crypto） | `tests/<algo>_kat_tests.rs` ≥ 2 组国标向量 |
| proptest（铁律 29） | crypto/storage 模块 ≥3 不变量 |

---

## 十五、附录：源码成熟度自标统计（本次审计实测）

| 成熟度 | 文件数（含子模块） | 典型代表 |
|--------|------------------|----------|
| `[Full]` | ~18 | SM2/SM3/SM4 核心算法、**SM9 全链路（W3 已对齐）**、Bitcask engine、HNSW insert、BM25 算法、IVF-PQ、KDF、constant_time、**HybridSearch（W2 已对齐）**、**text_hybrid_ops（W2 已对齐）** |
| `[Partial]` | ~57 | self_learning、graph_rag、graph_vector、hybrid_optimizer、turbo_quant、svfusion、crack_ivf、ivf2、learned_index_pla、alt_index、camal_tuner、diskann、approximate_query |
| `[Stub]` | 1 | materialized_view（DBSP） |

> roadmap 应基于此表对齐，不允许把 `[Partial]`/`[Stub]` 写成"✅ 已实现/已完成"。

---

## 十六、每项启动 checklist（铁律 5/6/15/26）

每开始一项 W* 任务前必须完成：

- [ ] `Get-Content <target_file> | Measure-Object` 确认文件余量（铁律 15）
- [ ] 若修改源码大文件，先 `Rename-Item xxx.rs xxx.rs.back`（铁律 5）
- [ ] 新增模块顶部加 `//! 实现成熟度: [Partial/Full]` 注释
- [ ] 写后 `Get-Content -Raw` 直读磁盘验证（铁律 26）
- [ ] `cargo check --lib` 零错误（铁律 7）
- [ ] `cargo test --lib <module>` 全绿（铁律 6）
- [ ] 成熟度自标与 roadmap 声明对齐
- [ ] 删除 .back 备份文件（铁律 5）

---

## 十七、与既有文档的关系

- 本文件是 [roadmap.md](roadmap.md) 的**审计补丁 + 实施计划**，不是替代
- 与 [TECH_DEBT_DISCUSSION.md](TECH_DEBT_DISCUSSION.md) 互补：后者记录"待议设计决策"，本文件记录"文档与代码不一致 + 代码层补救"
- 与 [PROJECT_STATUS.md](PROJECT_STATUS.md) 互补：后者是模块级状态总览，本文件是 roadmap 声明级核查 + W1-W13 排序执行

---

## 十八、推进进度跟踪

| 序号 | 项目 | 状态 | 完成日期 | 备注 |
|------|------|------|----------|------|
| W1 | P3 文档维护 | ✅ 已完成 | 2026-07-02 | 9 处虚假声明降级：私钥zeroize/GCM AAD 改✅；SM4-XTS/MVCC/SVFusion/DBSP/FFX/ARIES/PAX持久化/BulkInsert 改⚠️；DSQP操作数标注实际63个 |
| W2 | P2-2 HybridSearch | ✅ 已完成 | 2026-07-02 | 新增 tests/text_hybrid_boundary_tests.rs（6 测试全绿）；text_hybrid_ops.rs + hybrid_search.rs 自标 [Partial]→[Full] |
| W3 | P2-5 SM9 G2 修复 | ✅ 已完成 | 2026-07-02 | G2 bug 已在之前修复（非待办）；本次对齐过时注释：sign.rs/wrap.rs/mod.rs [Partial]→[Full]；验证：sm9_pairing_correctness_tests 8/8、sm9_kat_tests 8/8、sm9_signature_coverage_tests 15/15，全绿 0 ignored |
| W4 | P0-3 PAX 持久化 | ⬜ 未开始 | — | — |
| W5 | P1-1 DBSP Z-set | ⬜ 未开始 | — | — |
| W6 | P1-2 FFX 列式 JOIN | ⬜ 未开始 | — | — |
| W7 | P0-1 简化 MVCC | ⬜ 未开始 | — | — |
| W8 | P1-4 Bulk Insert | ⬜ 未开始 | — | — |
| W9 | P0-4 SM4-XTS | ⬜ 未开始 | — | — |
| W10 | P2-1 self_learning | ⬜ 未开始 | — | — |
| W11 | P0-4 SM9-CP-ABE | ⬜ 未开始 | — | — |
| W12 | P0-5 SVFusion GPU-Disk | ⬜ 未开始 | — | — |
| W13 | P0-2 ARIES 恢复 | ⬜ 未开始 | — | — |
