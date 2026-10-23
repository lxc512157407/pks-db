# Plan 59 — 列存 VECTOR 列全链工程

> 日期：2026-09-25 立项（BATCH-46 处置轮）；同日实现落地（Task 1-6）
> 状态：**已实现，验收全绿（2026-09-25）**——五门验收（§5）全过；根 tests/ 既有 18 失败经双 worktree 对照实证为 HEAD 既有、与本 plan 无关
> 来源：plan49 Task 2 前置缺口登记（`docs/plans/plan49-batch-vector-index.md:7`）+ `docs/audit/BATCH-45.md:13` + roadmap 遗留给排期第 ② 项
> 触发：五项遗留按计划标准处置（BATCH-46）——plan49 已明示"独立立项，非'插入后调索引'可闭环"，本 plan 即该独立立项
> 范围声明：覆盖**建表校验 → JSON 入参转换 → 类型校验 → 块构建/统计 → 读侧 → 索引接入**全链；吸收 plan49 Task 2（ColumnarInsert 向量索引）为本 plan Task 5

---

## 1. 背景：行存/列存 VECTOR 支持分界（2026-09-25 逐点亲验）

**行存路径已通**：`insert.rs:646` `index_vectors_batch`（BATCH-49a，plan49 Task 1）——`$vector`/`$vector_<name>` 字段插入后自动进向量索引（HNSW 本体仍逐条 insert，另案）。

**列存路径断链**：`execute_columnar_insert`（`crates/pks-executor/src/columnar_ops/columnar_write.rs`）全程无任何 `index_vector*` 调用，且写侧前半段（建表/转换/校验）无 VECTOR 通道。

## 2. 缺口复核修正（对 plan49 头注 :7 登记的三点勘误）

> plan49 头注登记时是初勘；本轮立项复核逐条亲验，**部分登记与现状不符，以下为精确缺口清单**（防后人按旧清单误工）：

| # | 环节 | 现状（file:line 亲验） | 判定 |
|:--|:---|:---|:---|
| 0 | `ColumnValue::Vector` 变体 | `pks-common/src/column_value.rs:67`（batch-3 已有）；`column_value_to_json` 回程臂在 `columnar_write.rs:294` | ✅ 已在（登记勘误：初判"变体缺失"有误，plan49 头注已自勘） |
| ① | `json_to_column_value` 双处 | executor 版 `columnar_write.rs:254-268`：JSON 数组落 else 臂降级 `Str`；storage 版 `pks-storage/src/pax_backend/utils/type_convert.rs:10-26`（`_ => Str(to_string)`）且 `:111` 测试**钉死**"数组→序列化字符串" | ⛔ 成立（真缺口） |
| ② | `ColumnBlock::from_values` / zone_map | **登记不成立**：`from_values` 经 `TargetType::Vector => fill_vector`（`pks-common/src/columnar_types/typed_column/from_values.rs:114`，实现 `:566-609` 定维校验完整）。**成立的部分**：zone_map 三条 fused 快路径仅 I64/F64/Str（`pks-storage/src/columnar_store/block/mod.rs:447-455`），Vector 落回退 `compute_zone_map` → `compare_values` 无 `(Vector,Vector)` 同型臂（`pks-common/src/columnar_types/column_type.rs:111-155`）→ rank 兜底、min/max 退化"首个向量" | ◐ 部分成立（精确化） |
| ③ | 建表/读侧 | **登记半不成立**：读侧 scan→`TypedColumn::get`→JSON 出口**已通**（`table.rs:398-413` / `typed_column/mod.rs:172-174` / `columnar_read.rs` 经 `column_value_to_json`）。**成立的部分**：建表类型映射仅 4 类 `"vector"` 落 `Str`（`columnar_write.rs:39-44`）；插入校验 `value_type_matches`（`:242-251`）仅 match 4 型、`_ => true` 兜底；manager 建表无类型校验（`pks-storage/src/columnar_store/manager.rs:27-32`） | ◐ 部分成立（精确化：断链在写侧半段） |
| ④ | 列存索引钩子 | `columnar_write.rs` 全文零 `index_vector*` 调用（plan49 Task 2 本体） | ⛔ 成立（真缺口） |

## 3. 设计要点

- **dim 权威表达**：`column_value.rs:66` 注释已定调"dim 由列 schema 权威表达"——建表 DDL 侧需携带维度元数据（`type: "vector", dim: N`），插入时按 schema 定维校验（对齐 `fill_vector` 的定维语义：维度不齐整列退化 null 占位，见 `from_values.rs:566-609`）。
- **json_to_column_value 的 schema 上下文**：函数需带目标列类型参数（或由调用方分流），JSON 数组 + 目标型 Vector → `ColumnValue::Vector`；**无 schema 上下文的旧语义**（数组→Str 序列化）是否保留为兼容行为，属 Task 2 决策点。`type_convert.rs:111` 的钉死测试如需改判，按"测试是产品行为的契约"纪律：本 plan 背书下显式修订并注明理由，不为绿灯改断言。
- **`value_type_matches` 兜底收紧**：现状 `_ => true`（未识别类型一律放行）是校验洞；Vector 臂落地后兜底改拒（或至少 Vector 列拒非 Vector 值）——VECTOR 列插 Str 必须响亮报错（plan49 头注"必报类型不匹配"的本意）。
- **zone_map 语义决策**：Vector 无全序，min/max 剪枝无 ANN 语义——建议 Vector 列 `has_stats=0`（对齐 plan46 嵌套帧"恒无统计"先例，`pax_io_v5.rs` PHYS_NESTED zone_map 恒 0），**禁**给 compare_values 加假序比较。
- **key 映射**：列存无主键，vector id = 行号 `start_row + idx`（plan49 Task 2 原案）；**compaction 行号漂移风险**——compaction 归并/回收墓碑后行号重排会使已建索引 id 失配，Task 5 需登记处置（禁写后置钩子 or 索引重建标记，实现时定夺）。

## 4. 任务分区（2026-09-25 落地注记）

- ✅ **Task 1 建表通道**：`ColumnDef` 加 `dim: Option<u32>`（`#[serde(default)]` 兼容旧序列化）；`execute_columnar_create` 解析 `vector(N)` 内联 / `"type":"vector","dim":N` 双语法，dim 缺失/0/负数响亮拒绝。全仓 45 处 `ColumnDef` 构造点机械补齐 `dim: None`（storage/executor/tests/benches/src-bin；docs/audit-reports 与 tests/audit_archive 快照不动）。
- ✅ **Task 2 JSON 入参转换**：executor 侧新增 `json_to_vector_value`（schema 感知，VECTOR 列 JSON 数组 → `ColumnValue::Vector`，非数值元素带表/列上下文报错）；**storage 侧 `json_to_column_value` 未动**——实现期核验其调用方全是无 schema 上下文的行存路径（pax_blocks/pax_table/filter/zone_map），降级 Str 契约对自身调用方正确，钉死测试无需修订（plan 立项时"双处改造"的预估按实证收敛为单侧）。
- ✅ **Task 3 插入校验**：`value_type_matches` 加 Vector 臂 + schema dim 定维校验（维度不齐=响亮拒绝，非静默截断）；其余未覆盖变体维持 `_ => true`（scope 纪律）。
- ✅ **Task 4 统计语义**：`compute_zone_map` 对 `TypedColumn::Vector` 早退（zone_map=None，无假 min/max）。
- ✅ **Task 5 列存索引钩子**（吸收 plan49 Task 2）：`execute_columnar_insert` 落盘前提取 VECTOR 列载荷（行号配对），释放列存锁后调 `index_columnar_vectors`（每 store 持锁一次；store 键 `{table}::{列名}` 对齐行存多字段键规则）；`vector-search` feature 门控。**compaction 漂移**：columnar_store 现无 compaction，行号稳定；风险登记在案（若未来引入 compaction，已建索引需重建标记）。
- ✅ **Task 6 端到端验收**：`columnar_vector_tests.rs` 6 测全绿（§5 五门）。

## 5. 验收门（2026-09-25 全过）

1. ✅ **建表**：`type: "vector"` 建表成功且 schema 带 dim（`vector(N)` 内联与 `"dim":N` 双语法）；dim 缺失/0/负数响亮报错。测试 `create_vector_column_inline_dim_syntax` / `create_vector_column_rejects_missing_or_bad_dim`。
2. ✅ **插入**：JSON 数组进 Vector 列全链落块（scan 出口与入参经 f32 往返等值）；Str 值/维度不齐/非数值元素响亮拒绝（带内 error 响应，🟠-18.9 契约）；失败批 0 行落盘（原子性）。测试 `insert_vector_roundtrip_and_rejections`。
3. ✅ **统计**：Vector 块 `compute_zone_map` 后 zone_map 恒 `None`（无假统计，剪枝保守放行）；I64 块统计不受影响。测试 `vector_block_zone_map_is_none`。
4. ✅ **索引**：列存插入后 vector-search feature 下自动建索引（store 键 `{table}::{列名}`），行号 id 正确、dim 来自 schema；维度不匹配批拒绝且不污染既有索引；feature 关闭时测试编译零错（`#[cfg]` 门控验证）。测试 `columnar_insert_indexes_vectors_by_row_id`。
5. ✅ **回归**：非 VECTOR 列旧行为不变（未知类型落 Str、dim=None）；`columnar_write_cov_tests` 10/10、`index_ops` 3/3、storage `columnar_store` 109/109、`columnar_manager_tests` 11/11、spatial 10/10 全绿；`type_convert.rs:111` storage 侧钉死测试**未动**（见 Task 2 实现注记）。

> 测试载体：`crates/pks-executor/src/columnar_ops/columnar_vector_tests.rs`（6 测，2026-09-25）。
> 遗留基线：根 `tests/` 的 `columnar_wal_tuner_boundary_tests`（17 失败）与 `storage_columnar_store_tests::test_block_stats`（1 失败）经**双 worktree 干净 HEAD 对照**实证为既有失败（WAL/zero_copy/column_value 域，与本 plan 改动域无交集），登记待另案。

## 6. 不做清单（防跑偏）

- ❌ HNSW 本体批量构建（plan49 Task 3 域，另行）。
- ❌ VECTOR 车道磁盘格式改造（enc 12 已在 batch-3 落地，本 plan 不动格式）。
- ❌ 给 Vector 加假全序/假 min-max（无 ANN 语义的统计一律不做）。
- ❌ 顺手改其他类型的 json_to_column_value 语义（scope 限 Vector 分流）。

## 7. 执行窗口建议

- 动工前双查：`columnar_write.rs` / `columnar_store` 域当前无同事 WIP（本轮 git status 亲验，开工前复查）；`pax_io_v5.rs` 域仍活跃，Task 4 不触碰该文件即无冲突。
- 编译验证门照常：`cargo check --lib`（CARGO_BUILD_JOBS=4）。

---

*文档版本：v1.1（2026-09-25 实现落地——Task 1-6 全落、五门验收绿、storage 侧转换按实证收敛为 executor 单侧；v1.0 同日立项，含对 plan49:7 初勘的三点复核修正）*
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-executor/src/vector_ops/index_ops.rs:50`
  - `crates/pks-executor/src/columnar_ops/columnar_write.rs:174`
- **登记册 note**：Task1-6✅(五门验收);18既有失败无关
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

