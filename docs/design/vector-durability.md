# 设计方案：向量「随行耐久落盘」—— `$vector` 进主行存，一步到位的终态

- **状态**：**已决（采用选项 A，一步到位）**
- **作者**：CodeBuddy（AI 辅助） + 用户评审
- **日期**：2026-09-28（决策轮次见 §9）
- **关联**：AI 原生定位（SQL+向量同一事务）、`code-review-20260927.md`、本项目 Code Review 第六/七轮
- **一句话目标**：让「SQL 行 + 向量」在**提交边界**上严格一致且可精确回读，把"AI 原生同一事务"的招牌做实，而非仅"同一次调用同步维护"。
- **本轮决策**：用户裁定——**B 是做完即拆的过渡态，A 才是终态；开源前夕不做两遍，直接一步到位的 A**。故本方案从"分阶段 B 先 A 后"改写为"**A 一步到位**"。选项 B（向量 WAL）、C（重嵌入降级）保留为**历史备选与降级手段**，不再作为默认路径（见 §4 / §9）。

---

## 0. 为什么需要这份方案（问题陈述）

PKS-DB 对外主张是**原生为 AI Agent 设计的数据库**：SQL 行与向量**内置一体、同一事务**，避免传统"SQL 库 + 外挂向量库"双写不一致。

但当前实现有一个**一致性黑洞**，在崩溃恢复场景下直接动摇这个招牌：

> **向量不在 commit 链路上落盘。**

- 行数据（KV/PAX）在 `COMMIT` 时已耐久（崩溃后行还在）。
- 向量只活在**内存 HNSW 索引**里，且仅在**显式 `flush()` / `Drop` / `SHUTDOWN`** 时写成 `.pksv` 文件（`crates/pks-engine/src/db_construct.rs` 调用 `vector_persist::load_vector_stores` 回放）。
- 于是：**崩溃发生在"行已提交、向量未 flush"之间 → 行存活、向量丢失/陈旧**，重启后向量检索结果与已提交行不一致。这与"同一事务一致"的承诺矛盾。

此外，当前**根本没有把 `$vector` 回读给客户端的 API**（见 §1 核实），而回读是 AI Agent 的真实且高频需求（见 §3）——这进一步要求向量必须可被精确取回。

---

## 1. 现状核实（已用代码事实背书，非臆测）

| 事实 | 证据 | 含义 |
|---|---|---|
| 耐久写只投影 **schema 字段**，`$vector` 非 schema 列 → **不随行落盘** | `pks-common/src/storage_backend/varlen.rs` `values_to_compact`（PAX 二进制路径）；`pks-bitcask/.../backend_impl/utils.rs` `hashmap_to_row`（bitcask 路径）；`pks-executor/src/select/select_pk.rs` `build_row_from_values`、`:313` `merge_values_into_row` | 行里没有向量，不能从行重建向量索引（曾实测重建为空，见 §9） |
| 向量检索响应只回 `_id` + `_score` | `vector_ops/search_ops.rs`、`vector_ops/text_hybrid_ops.rs`；全仓无 `with_vector`/`return_vector`/`include_vector` 开关 | 当前**不支持回读 `$vector`** |
| 恢复靠 `.pksv` 回放，不在 commit 链路 | `db_construct.rs::recover_from_disk` → `vector_persist::load_vector_stores`；`vector_persist.rs` | 崩溃未 flush → 向量与行不一致 |
| `Row` 是**位置式定长数组**：`field_names: Arc<Vec<String>>` + `values: SmallVec<CompactValue>`（一一对应） | `pks-common/src/value.rs` | `$vector` 不能简单 append 到 `values`，否则所有位置契约错位；A 须走**独立的系统列通道**（见 §6.1） |
| 已存在 `CompactValue::Vector(Box<[f32]>)` 变体 | `pks-common/src/value.rs` | 系统列通道可直接承载 `$vector`，维度由长度推导，无需冗余存 dim |
| 写入有**两条耐久表示**：`Row`（JSON/serde 路径）+ `&[CompactValue]`（bitcask 二进制快路径 / PAX） | `crates/pks-bitcask/src/bitcask_backend/backend_impl/write.rs` `insert_many_binary__shell`/`insert__shell`；`crates/pks-common/src/storage_backend/storage_trait.rs`（写入族 trait 方法多处） | A 须**两路都改**且保持非向量行字节兼容 |
| HNSW 支持按 id 取原向量 | `pks-vector/src/storage/vector/hnsw/types.rs` `get(id)`、`router_core.rs:306` `get(id)` | 回读与重建均可精确取向量 |
| 向量 store 键：`$vector` → `table`；命名向量 → `table::name` | `vector_ops/search_ops.rs::vector_store_key` | 多向量列需按 `table` / `table::name` 整体处理 |

> ⚠️ 重要纠偏：曾一度据此推断"SELECT 不回带 `$vector` → 向量只活内部、不用耐久"。**该推断过度**——"当前代码未实现"≠"业务不需要"。回读是必要的（§3），故耐久化必须保证**回读向量与崩溃前逐位一致**。

---

## 2. 目标与非目标

**目标（Goals）**
1. 向量与行在**同一提交边界**耐久：行提交成功 ⟺ 向量持久化（搭乘行已有的 fsync，无第二次耐久流）。
2. 崩溃/重启后，向量检索结果与已提交行**严格一致**（不丢、不陈旧、不幽灵）。
3. 支持**精确回读**已存 `$vector`（新增 `with_vector` API），重启后回读值不变。
4. 改动**不破坏**现有行格式契约的语义：所有既有的按位置读取/过滤/SELECT 代码零改动；**非向量表的既有字节布局保持兼容**（格式版本号 bump + 旧库升级策略，见 §6.5）。
5. 通过"先红后绿"的回归测试关门（§7），杜绝"静默无操作"式回归（前车之鉴见 §9）。

**非目标（Non-Goals）**
- 不在此方案内做向量检索算法（HNSW/DiskANN）本身的性能优化。
- 不处理"跨副本 CRDT 合并向量"的分布式一致性（属另一议题）。
- 不要求所有表强制开启向量耐久（按 feature / 表级开关可选；仅当表实际含 `$vector*` 系统列时写入 side 段）。

---

## 3. 回读 `$vector` 是不是真实需求？（多视角分析）

**结论：是，且常见。** 即便当前代码未实现，正常 AI Agent 链路普遍会撞上：

| 场景 | 需回读 `$vector`？ | 在 Agent 链路中的常见度 |
|---|---|---|
| ① RAG 检索（top-k 文档喂 LLM） | 否（只要文本 payload） | 最高频（~80%） |
| ② 导出 / 迁移 / 备份可移植（换模型、迁 Parquet/ONNX、A/B 两版 embedding） | **是**（批量导出向量） | 运维常见，开源后必被问 |
| ③ 记忆去重 / 聚类 / 概念漂移检测 | **是**（批量拉向量算距离） | 生产级 Agent 很常见 |
| ④ 客户端 rerank / 跨编码器融合 | 有时（常改为"重算文本 embedding"绕开） | 中 |
| ⑤ 向量算术（king−man+woman） | **是** | 小众但真实 |
| ⑥ 可解释性 / 调试"为何命中" | **是** | 开发期高频 |

**对设计的影响（关键）**：回读需求直接判了"恢复时按文本重嵌入"这个半修复的死刑——
- 用户**直接 inline 提供 `$vector`** 的表 → 无文本可重嵌 → 必丢；
- 即便 auto-embed 表，重嵌入是另一次模型推理，产出**不保证与原向量逐位相同** → 回读一致性破功。

因此：**向量必须以"精确字节"持久化**（随行行存，本方案），重嵌入只能作容灾降级，不能当一致性保证。
（参考系：Milvus / Qdrant / pgvector 均支持 `RETURN vector`，PKS 作为"AI 原生"库不支持回读本身即一条会被喷的点。）

---

## 4. 候选方案与选项对比（A 已选，B/C 降级）

### 选项 A（✅ 已采用，终态）：让 `$vector` **随行耐久落盘**（进入主行存的系统列通道）
在耐久写漏斗（`values_to_compact` / `hashmap_to_row` / `build_row_from_values` / `merge_values_into_row`）把 `$vector*` 抽离 schema 投影、填入 `Row.system_values` 系统列通道；耐久 envelope（bitcask 值 / PAX 行）在 system 段非空时写 side-blob；SELECT 按需（`with_vector`）回带。

- ✅ **最直接兑现"同一事务"**：向量搭乘行**已有的** commit/fsync，无新耐久机制、无第二次 fsync、无新子系统（对比 B 的向量 WAL）。
- ✅ 回读与恢复都**简单且精确**：向量就在行里，从行读；崩溃后 `rebuild_vector_indexes_on_recover` 从行重建 HNSW（本方案早期因行无 `$vector` 失败的重建逻辑，**在 A 终态重新成立**）。
- ✅ **单一真相源**：行即向量真相源，`.pksv` 降级为可选"索引检查点加速"，不再是正确性依赖。
- ⚠️ **爆炸半径集中但可控**：触碰所有表的**行格式 envelope**（bitcask + PAX + 解码 + merge + SELECT + 备份恢复）。但本设计通过"**系统列通道不进 `field_names`/`values` 位置数组**"把对既有按位置代码的冲击降到零，且"仅非空时写 side 段"保证非向量行字节兼容。配合完整回归套件（§7）护航，可接受。

### 选项 B（降级为历史备选，不再默认）：向量 **WAL / 提交即持久**（独立向量日志）
commit 时把向量变更 append 进向量 WAL 并 fsync，与行的 fsync 同边界；flush/关机合并成 `.pksv`。

- ✅ 最小爆炸半径：新增隔离的 WAL 模块，不碰行格式 envelope。
- ❌ **被否决作默认**：它本质是"做完即拆"的过渡——一旦 A 落地，WAL 整块退役，等于在开源前夕写两遍耐久子系统、留一手过渡代码。用户明确："开源前夕还是要一步到位的。" 故 B 仅在"评审方坚持零触碰行格式"时作为备选保留。
- ❌ 新增"两条耐久流 fsync 对齐"的额外一致性负担（正是 A 想避免的）。

### 选项 C（仅作容灾降级，永不作一致性方案）：恢复时按文本**重嵌入**
- ❌ 直接否决作一致性方案：inline 提供向量的表无法恢复；auto-embed 表重嵌向量不保证逐位相同（破坏回读）。
- ✅ 仅可作"旧库升级 / side 段损坏"时的**容灾降级**（明确标注"非一致性保证"，见 §6.5）。

### 对比表

| 维度 | A 随行行存（采用） | B 向量 WAL（备选） | C 重嵌入（降级） |
|---|---|---|---|
| 同一提交边界耐久 | ✅（搭乘行 fsync） | ✅（需对齐 fsync） | ❌ |
| 精确回读 | ✅（行内直读） | ✅（HNSW get） | ❌ |
| 恢复正确性/简单度 | ✅（扫行重建） | ✅（重放 WAL） | ❌ |
| 爆炸半径 | 中（系统列通道，位置契约零冲击） | 小（隔离新增） | 小 |
| 新子系统 | 无 | 有（WAL） | 无 |
| 过渡/退役成本 | 无（终态） | 高（做完即拆） | — |

---

## 5. 决策（Recommendation）：直接采用 A，一步到位

> **结论：选项 A 一步到位，不做 B 中间态。**
> 理由（知其所以然）：
> 1. A 是**最干净地兑现"AI 原生同一事务"招牌**的终态——向量搭乘行已有的 commit/fsync，无新耐久子系统、无第二条 fsync 流、无 WAL 退役负担。
> 2. 用户裁定：B 是"做完即拆"的过渡代码；开源前夕做两遍（先 B 后 A）只会留过渡烂账、增加评审与维护成本 → **直接做终态 A**。
> 3. 技术前提已核实（§1）：`Row` 是位置式定长数组，但 `CompactValue::Vector` 已存在 → A 只需新增一个**系统列通道** `Row.system_values`，**不进入 `field_names`/`values` 位置数组**，从而所有既有按位置读取/过滤/SELECT 代码零改动，爆炸半径可控。
> 4. 回读需求（§3）让 A 的优势放大：回读/恢复都简单精确，且 `.pksv` 可退居"可选检查点加速"而非正确性依赖。
> 5. 风险靠"先红后绿"回归关门（§7），而非靠推理拍板（前车之鉴：静默无操作的重建方案曾险些合入，见 §9）。

---

## 6. 详细设计（选项 A 终态）

### 6.1 行格式扩展：system_values 系统列通道
- `Row` 新增字段：
  ```rust
  pub struct Row {
      pub key: i64,
      pub field_names: Arc<Vec<String>>,
      pub values: SmallVec<[CompactValue; 8]>,
      pub system_values: HashMap<String, CompactValue>, // NEW：$vector / $vector_* 系统列
  }
  ```
- **关键约束**：`system_values` **不进入 `field_names`/`values` 位置数组**，故所有既有的按位置读取/过滤/SELECT/`filter_rows`/`merge` 代码**零改动**。
- 约定：凡以 `$vector` 开头（`$vector`、`$vector_<name>`）的字段属系统列，写入/读取都走 `system_values`；逻辑 schema 字段（`field_names`）不变。`system_values` 为空时（绝大多数表）行布局与旧版等价。

### 6.2 写入漏斗（两条耐久表示都改，保持非向量行字节兼容）
- **bitcask Row 路径**：`hashmap_to_row`（`utils.rs:96`）与 `build_row_from_values`（`select_pk.rs:298`）在按 `field_names` 投影 `values` 之前，用 `extract_system_values(&mut values)` 把 `$vector*` 抽离 → 填入新建 `Row.system_values`。
- **bitcask 二进制快路径 / PAX 路径**：`values_to_compact`（`crates/pks-common/src/storage_backend/varlen.rs`）与 `storage_trait.rs`、`insert_persist.rs` 同样在 compact 前抽出 `$vector*`；`&[CompactValue]` 二进制快路径（`insert_many_binary__shell`、`replace_binary__shell`）经 side 段承载。
- **统一工具（单一事实来源）**：在 `pks-executor/src/utils.rs` 新增
  - `pub(crate) const VECTOR_SYSTEM_PREFIX: &str = "$vector";`（匹配 `$vector` 与 `$vector_*`）
  - `fn extract_system_values(values: &mut HashMap<String, Value>) -> HashMap<String, CompactValue>`：抽出所有 `$vector*` → `CompactValue::Vector`，返回并从原 map 删除，供三处写入漏斗共用。
- **side 段落盘策略（字节兼容）**：仅当 `system_values` 非空时，写一份同 key 的 side-blob（如 `<key>.sys` 或行内 envelope 前缀 + 格式版本号 bump）；非向量行不写 side 段 → **既有字节布局不变**。旧库（无 side 段）按 §6.5 升级。

### 6.3 读取 / 回读
- **解码路径**：bitcask 读值、PAX 列解码把 side 段/envelope 的 system 段还原进 `Row.system_values`。
- `SELECT` / `VectorSearch` / `HybridSearch` 新增 `with_vector: bool`（默认 false，保持现有 `_id`+`_score` 行为不变）：true 时从 `system_values` 取 `CompactValue::Vector` 精确回带。
- 协议层 `protocol_types/request.rs`、`DsqpResponse` 序列化增加字段；MCP 层转发。

### 6.4 崩溃恢复（终态，最简洁）
- **删除 `.pksv` 作为一致性边界的依赖**：向量随行，故 `rebuild_vector_indexes_on_recover` 扫描耐久行、从 `system_values` 取 `$vector` 重建 HNSW（**此前因行无 `$vector` 失败的逻辑在 A 终态重新成立**）。
- `.pksv` 降级为可选"索引检查点加速"（flush/SHUTDOWN 仍可写，缩短重启重建时间），**不再是正确性依赖**。
- `db_construct.rs::recover_from_disk` 末尾调用 `rebuild_vector_indexes_on_recover()`（与现有 `rebuild_text_indexes_on_recover` 并列）。

### 6.5 兼容 / 迁移
- 旧库（无 side 段 / `system_values` 全空）：打开检测缺失 → 对 auto-embed 表按文本**重嵌入降级**（C，明确标注非一致性保证），对 inline 向量表标记"向量缺失、需重导"。
- 维度/模型变更：回读出的旧向量与当前模型维度不符时，返回错误而非静默错配。
- 格式版本号 bump + 升级检测脚本，避免静默打开不兼容旧库。

### 6.6 feature 门控
- 全部改动在 `vector-search` / `ai-native` feature 下；默认 feature 编译零影响（与现有 `rebuild_text_indexes_on_recover` 同款"外层无条件、内部 cfg 门控"手法，保证 `pks-engine` 默认构建不受累）。

---

## 7. 测试计划（回归关门，先红后绿，杜绝"静默无操作"式回归）

1. **崩溃→重启→检索一致性（核心回归，先红后绿）**：insert 向量行 → **不 flush 直接模拟崩溃**（drop executor，不调用 SHUTDOWN）→ 重新 open → 断言向量检索结果与插入前一致（不丢、不陈旧）。**曾因"行里没 `$vector`"失败过；A 落地后必须绿。**
2. **崩溃→重启→精确回读一致性**：同上，额外断言 `with_vector` 回读向量与插入时**逐位相等**（浮点精确，`CompactValue::Vector` 字节比对）。
3. **行格式契约回归（五路径）**：insert / upsert / update / 显式事务 / 备份恢复，断言 `$vector` 在相应阶段正确落盘→重建；**现有全量测试分片跑不引入新失败**。
4. **位置契约零回归**：断言 `field_names`/`values` 与旧版完全一致（系统列不污染位置数组）；既有按位置读取/过滤/SELECT 用例全绿。
5. **非向量行字节兼容**：无 `$vector` 的表，落盘字节与旧版一致（side 段不写）；旧库可正常打开。
6. **降级路径**：side 段损坏 / 旧库无向量时，auto-embed 表重嵌入降级不 panic、inline 向量表给明确错误。
7. 复用既有 `dsqp_vector_e2e_tests.rs` 语料（SIFT1M）做规模自洽校验。

---

## 8. 风险与缓解

| 风险 | 缓解 |
|---|---|
| 系统列通道改动触碰核心行 envelope（bitcask + PAX 两路） | 系统列**不进** `field_names`/`values` 位置数组 → 既有按位置代码零改动；"仅非空时写 side 段"保证非向量行字节兼容；§7 五路径 + 位置契约回归守护 |
| 二进制快路径（`&[CompactValue]`）遗漏 system 段 → 向量丢 | 统一 `extract_system_values` 单一事实来源，三处写入漏斗共用；side 段在「任意写入路径」统一落盘；回归测试覆盖二进制快路径 |
| 旧库升级缺向量 | 显式降级（C）+ 运维提示，不静默；格式版本号 bump 检测 |
| `CompactValue::Vector` 维度与当前模型不符 | 回读时维度校验，不符返回错误而非静默错配 |
| 存储膨胀（行 + HNSW 各一份向量） | 与 WAL 方案代价相当（WAL 也存一份全精度向量）；可选 `.pksv` 检查点仅加速不增常驻 |

---

## 9. 决策记录（Decision Log / 演进轨迹）

> 记录本决策如何从事实驱动地演进，便于团队"知其然知其所以然"。

1. **第一轮**：发现"`$vector` 不随行落盘" → 直觉建议 A（随行落盘）。
2. **第二轮**：写"从耐久行重建索引"方案 → 回归测试**实测索引空**（行里确实无 `$vector`）→ 回滚；一度改推 B（向量 WAL），理由含"SELECT 不回带 `$vector`"。
3. **第三轮（纠偏）**：用户指出"当前代码没回读 ≠ 业务不需要"。核实全仓无 `with_vector` API（当前确实无），但属"未实现"而非"不需要"。
4. **第四轮**：多视角分析 AI Agent 回读场景（导出/去重/聚类/调试/可移植，§3）→ 回读是真实且常见需求 → 回读需求让 A 重新有吸引力，但 A 的**行格式高爆炸半径**在开源前风险高 → 当时定调 **B 先落地、A 作终态整合**。
5. **第五轮（本轮纠偏，用户裁定）**：用户指出"**B 是中间态、A 是终态；开源前夕不做做完即拆的过渡代码，要一步到位**"。重新核实技术前提：`Row` 是位置式定长数组、但 `CompactValue::Vector` 已存在 → A 可通过**独立的系统列通道 `Row.system_values`** 实现，位置契约零冲击、爆炸半径可控。**决策翻转为：直接采用 A 一步到位，B/C 降级为历史备选与容灾降级。** 本文档从"分阶段"改写为"A 终态"。

6. **第六轮（PAX 闭环 + 举证纠偏）**：用户质疑"PAX 实现路径是否真的没实现（几处都说不实现）"。不臆断、以证据定论：
   - **静态取证**：`pks-storage/src/pax_backend/` 下 19 处 `Row{..system_values..}` 构造**全部**为 `HashMap::new()`；全仓仅 bitcask `hashmap_to_row`（`utils.rs:121`）+ bitcask 解码（`row_codec.rs:338/363/381/400`）+ 执行器 `select_pk.rs:302/329` 三处真正填充——PAX 侧零填充、零落点。
   - **运行时取证**：默认引擎探针实测 `with_vector=true` 回带 `$vector` 的行数 = **0 / 6**（向量索引可召回、行内系统段恒空）——**红色基线**。
   - **最小接入点确认**：PAX WAL（`PaxWalOp::Insert(HashMap)`）经 `encode_fields` **全量**携带 `$vector`（含 `$vector_*`），回放闭包 `insert_row` 处按 schema 投影丢弃。
   - **落地**：`PaxTable` 增 per-key sidecar + 写抽取/读挂载 + WAL replay 还原 + 冷层旁车 `.pax.sys`；回归 4 passed、先红后绿。结论：文档"未实现"属实，本轮补齐。

7. **第七轮（收尾：bitcask update 对称性 + lazy 死代码清理）**：补齐"最后一处已知不对称"并清理取证产生的临时/死代码。
   - **bitcask update 三重缺陷**：`Row::set` 对非 schema 键**追加**进位置数组 → update 携带 `$vector` 时（a）位置契约被污染、（b）系统列被降级为普通列、（c）向量无法耐久。三处 update 应用点统一改走 `merge_system_columns` + 位置循环跳过。**先红后绿**已举证（见 §10 进度注记）。
   - **lazy 旁车取证**：探针实测 lazy 无行级访问面 → 删除不可达加载分支与临时探针；`load_system_values_from_file` 的 `require_row_exists` 参数随之收敛为**恒守卫**（唯一调用者恒需守卫，`false` 分支沦为生产死代码 + 过时注释）。
   - **回归**：bitcask update 50 passed、`pax_table` 121 passed、`reopen_cycle_tests` 6 passed、`sys_sidecar` 3 passed、`lazy_route_positive` 6 passed、PAX 耐久 4 passed、崩溃恢复 3 passed。

**一致性原则**：任何"向量持久化"改动，必须先有"先红后绿"的崩溃一致性回归，再合入——绝不靠推理拍板（前车之鉴：静默无操作的重建方案曾险些合入）。

---

## 10. 实现清单（A 一步到位，供实现阶段逐条勾选）

> **实现进度（2026-09-28）**：
> - ✅ **bitcask 路径已闭环**：#1/#2/#4/#5/#6/#7(bitcask 读值解码)/#8/#9/#10 全部落地，
>   崩溃一致性回归 `tests/vector_durability_crash_tests.rs` **3 passed**（含 #15 重建 + #16 逐位回读 + 幂等）。另修 `rebuild_vector_indexes_on_recover` 非幂等缺陷（`.pksv` 检查点与行重建叠加 → 重复条目）。
> - ✅ **PAX（默认引擎）路径已闭环**（本轮）：`PaxTable` 新增 per-key 系统列 **sidecar** `system_values: FxHashMap<i64, HashMap<String, CompactValue>>`（不进 `field_names`/`values` 位置数组）。写侧 `insert_row` 投影前经 `extract_system_columns` 抽取、`update_row` PATCH 合并（null 撤销）、`delete_row` 移除；**WAL replay 经 `insert_row`/`update_row` 自动还原**（`PaxWalOp::Insert(HashMap)` 本就携带 `$vector`，此前在闭包 `insert_row` 处丢弃是最小接入点）。读侧点查 `attach_system_values` + 扫描收口 `attach_system_values_batch`（`do_scan*`）+ `merge_rows_by_key` 防热区空段遮蔽。冷层新增旁车 `<table>.pax.sys`（`utils/pax_io/sys_sidecar.rs`，仅非空时写、与 `.pax` 同批原子写、open 回放），覆盖 `save()`/`save_incremental()` 的 WAL checkpoint 后场景。
>   回归 `tests/pax_vector_durability_tests.rs` **4 passed**（同进程回读 / 崩溃重启 top-N 一致 / 逐位回读 / 位置契约零回归 / 优雅重开幂等 / 非向量行共存）；**先红后绿**：修复前实测默认引擎 `with_vector=true` 回带 `$vector` 行数 = **0/6**（红色基线，见决策记录 §9.6）。
> - ⚠️ **重要坑**：`PksDb::open_path` 默认引擎为 **PAX**（非 bitcask）；`impl Drop for PksDb` 会 `flush()` 落盘 `.pksv` 向量检查点（故"drop 模拟崩溃"需先删除 `<dir>/vectors` 才成立）。PAX 生产路径不调 `save()`（`PksDb::flush` 只把 buffer 刷进内存块），故 WAL replay 是崩溃恢复主通道，旁车覆盖显式 checkpoint 场景。
> - ✅ **bitcask update 路径系统列 PATCH 已闭环**（本轮收尾）：修复前 `update_with_txn_impl` / `prepare_update_row` / `update_atomic_impl` 三处 update 应用点直接 `row.set(k, ...)`，而 `Row::set` 对不在 `field_names` 的键会**追加**进位置数组（`value_impl.rs` `set`）——既把 `$vector` 降级成普通 schema 列污染位置契约，又使其无法经 `system_values` 随行耐久。新增 `bitcask_backend::utils::merge_system_columns(row, values)`（与 `hashmap_to_row` 同一 `extract_system_columns` 转换，逐位无损；显式 null 撤销、非空覆盖/新增），三处 update 先合并再在位置循环 `continue` 跳过 `$vector*`。回归 `crates/pks-bitcask/src/bitcask_backend/update_tests.rs::system_column_update_tests` **4 passed**（单行/批量/原子三路径 + null 撤销 + 位置契约守恒），且**先红后绿**：临时停用 `update_with_txn_impl` 的合并调用 → 依赖该路径的 2 个用例失败（`system_values` 为 `None` / `field_names` 与 `values` 不等长），恢复后转绿。
> - ⚠️ **`open_path_lazy` 不加载系统列旁车**（取证结论）：lazy baseline 行仅在 `lazy_sources` 中以 `ColumnarChunk` 按需流式暴露，**无行级 `Row` 访问面**（运行时探针实测 `has_lazy_scan=true` 时 `get` 恒 `None`、`scan` 恒 0 行），旁车内容无处挂载 → 曾经的 lazy 旁车加载为**不可达死代码**，已移除。旁车加载恒开完整性守卫（条目 key 须仍在 `.pax` 基线，防"已删向量经旁车幽灵复活"）。

| # | 文件 | 改动点 | 说明 |
|---|---|---|---|
| 1 | `crates/pks-common/src/value.rs` | `Row` 增加 `system_values: HashMap<String, CompactValue>` 字段（+ serde 派生，若 Row 走 serde） | 系统列通道载体；不进 `field_names`/`values` |
| 2 | `crates/pks-executor/src/utils.rs` | 新增 `VECTOR_SYSTEM_PREFIX` 常量 + `extract_system_values(&mut HashMap) -> HashMap<String, CompactValue>` | 单一事实来源，三处写入漏斗共用 |
| 3 | `crates/pks-common/src/storage_backend/varlen.rs` `values_to_compact` | 调用 `extract_system_values` 抽出 `$vector*`，返回/附带 system 段 | PAX / `storage_trait` 写路径 |
| 4 | `crates/pks-bitcask/src/bitcask_backend/utils.rs` `hashmap_to_row` | 投影前抽 `$vector*` 进 `Row.system_values` | bitcask Row 路径 |
| 5 | `crates/pks-executor/src/select/select_pk.rs` `build_row_from_values`、`:313` `merge_values_into_row` | 路由 `$vector*` 到 `system_values`（修复 update 时因 key 不在 field_names 被静默丢弃） | 读 / PATCH 路径 |
| 6 | `crates/pks-common/src/storage_backend/storage_trait.rs`、`crates/pks-executor/src/insert/insert_persist.rs` | 统一抽 system 段；设计 side-blob/envelope，**仅非空时写**，保持非向量行字节兼容 | 两路耐久表示都改 |
| 7 | bitcask 解码 / PAX 列解码 | 把 side 段/envelope 的 system 段还原进 `Row.system_values` | 读路径闭环 |
| 8 | `crates/pks-executor/src/utils.rs` + `crates/pks-engine/src/db_construct.rs` | `rebuild_vector_indexes_on_recover`（从 `system_values` 重建 HNSW）；`recover_from_disk` 末尾调用 | 终态恢复，`.pksv` 退居可选检查点 |
| 9 | `crates/pks-executor/src/vector_search.rs`、`vector_ops/*` + `protocol_types/request.rs` + `DsqpResponse` + MCP 层 | `with_vector: bool` 回读 API（默认 false） | 精确回读 |
| 10 | 回归测试（§7 全部） | 崩溃→重启→检索+回读逐位一致（先红后绿）；旧库升级降级；五路径 + 位置契约零回归 | 关门 |

---

## 11. 开放问题（待评审裁定）

1. ~~评审是否接受直接跳到 Phase 2（选项 A）~~ → **已决：采用 A，一步到位。**
2. ~~side 段落盘形式：`<key>.sys` 独立 blob vs 行内 envelope 前缀？倾向"仅非空时写 side blob"，对旧行侵入最小。~~ → **已决：bitcask 走行内 envelope 系统段（`row_codec` 的 `SYSTEM_SECTION_MARKER=0xFE` 尾段，仅非空时写）；PAX 走独立旁车文件 `<table>.pax.sys`（仅非空时写、与 `.pax` 同批原子写）。** 两路均对既有字节布局与文件集零破坏（非向量表不产生任何新字节/新文件）。
3. 旧库无向量数据的升级提示，走"重嵌入降级"还是"要求重导"更合预期？
4. 回读 API 默认行为：保持 `_id`+`_score` 不变（推荐），还是默认带向量？
