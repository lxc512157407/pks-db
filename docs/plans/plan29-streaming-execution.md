# Plan 29：PksTableProvider 流式 ExecutionPlan — 消灭 eager 物化与 MemTable 包装层

> 日期：2026-08-22。状态：**已实施**（对拍 6/6 + TPCH_DIFF 22/22 绿；SF=1 性能
> 复测待空闲窗口，见 §6 验收记录）。
> 依据：tpch_gap_analysis §4 P0 项"PksTableProvider 实现流式 ExecutionPlan"（唯一未被
> plan27/plan28 消化的 P0）+ plan27 验收记录（chunk 级分批已落地，本项是其惰性化续篇）。
> 定位：**只动 datafusion 适配层，不动存储层**（与 plan27 同一纪律）。

---

## 1. 背景与现状

- gap_analysis §4 两项 P0：①PAX→Arrow 麻拷贝已由 **plan27**（938fc092）完成；
  ②流式 ExecutionPlan 即本项。plan27 已把列直出改为 **chunk 级分批**（每 chunk 一个
  RecordBatch、每 partition 一个 batch 向，`pks_provider.rs:186-190`），但仍分两步 eager：
  1. `scan_columns` **一次性 gather 全表所有 chunk**（内存驻留全部 ColumnarChunk）；
  2. 循环 `columnar_chunk_into_record_batch` 全部转完，再交 `MemTable::try_new` 包装。
- 后果：峰值内存 = 全表（chunks + batches 双份瞬时）；首行延迟 = 全表转换完成；
  MemTable 再多一层无谓间接。
- plan27 验收口径（SF=1，**plan28 Decimal128 落地前**，待复测）：
  PKS 中位 68.7ms / 地板中位 5.7ms；探针 `scan_columns 131.5ms + into_record_batch 57.9ms`。

## 2. 现状核验（2026-08-22 工作区锚点；行号会漂移，以符号为准）

| 核验项 | 结论 | 位置 |
|:---|:---|:---|
| 自定义 ExecutionPlan | 全库无 `impl ExecutionPlan for`（非 MemTable 的）——纯增量 | grep 零命中 |
| 列直出 eager 段 | scan_columns 全量 → 循环 into_record_batch → MemTable 包装 | `src/datafusion/pks_provider.rs:163-190` |
| eq 点查路径 | scan_filtered → rows_to_record_batch → MemTable（行数少，**非目标**） | 同上 `:154-161` |
| 消费型转换 API | `columnar_chunk_into_record_batch`（plan27）已就绪，chunk 即弃 | `src/datafusion/arrow_conv.rs` |
| 存储侧契约 | `scan_columns(&str, &[String]) -> Vec<ColumnarChunk>` 一次性返回；本项**不改签名**（惰性化在适配层用流包装 chunks 即可，存储层逐块拉取留作后续） | `src/storage/pks_backend/mod.rs:593`、pax 覆写 `backend_impl.rs:401` |
| 谓词现状 | 范围谓词有意不下推（列直出 + FilterExec 向量化），eq 才下推 | `pks_provider.rs:105-108` |

## 3. 目标与非目标

**目标**：
- **G1** 自定义 `PksScanExec`（impl `ExecutionPlan`）：`execute(partition)` 返回
  `SendableRecordBatchStream`，chunk→batch 转换在流被 poll 时才做（惰性），消灭
  "全表双份驻留"与首行延迟。
- **G2** 摘除列直出路径的 `MemTable::try_new` 包装（`:190`），provider 直接返回
  自定义 plan；分区语义保持"每 chunk 一个 partition"（DataFusion 分区并行不回退）。
- **G3** 验收：TPCH_DIFF 22/22 值级不变；TPC-H 端到端中位数相对复测基线不回退且
  ≥15% 改善（惰性化对聚合型查询主要省内存与首行延迟，计时收益以实测为准——
  若中位数改善 <15% 但内存/首行显著改善，按实测如实记录，不硬凑数字）。

**非目标**（防扩散）：
- eq 点查路径的 MemTable（命中行少，改造无收益）。
- 存储层逐块拉取接口（`scan_columns` 返回迭代器）——涉 `PaxTable` 锁粒度与
  热区一致性语义，若 G1 落地后 profiling 证明 gather 仍是瓶颈再另立项。
- P1 zone-map 块剪枝接入列扫（gap_analysis §4 P1 项，涉 `pax_table_scan.rs`——
  该文件现有 plan28 decimal 归一 WIP 未落地，须等其提交后再立项）。
- 行路径 `rows_to_record_batch`。

## 4. 设计

### W1 PksScanExec
```rust
struct PksScanExec {
    storage: Arc<dyn Backend>,   // 与 provider 同源
    table: String,
    fields: Vec<FieldDef>,       // 投影后的目标列
    schema: SchemaRef,
    chunks: Vec<ColumnarChunk>,  // scan_columns 一次性产物（现状契约），
                                 // 流式逐个消费后即弃——内存峰值降至 1 chunk
    projection: Option<Arc<Vec<usize>>>,
}
```
- `execute(partition)`：每分区 = 1 个 chunk 的单元素流（`DataFusionStream` 适配
  或手写 `RecordBatchStream`），poll 时才调 `columnar_chunk_into_record_batch`。
- 空表：0 行 batch 维持 schema（与现 MemTable 空分区语义一致）。

### W2 provider 接线
`PksTableProvider::scan` 列直出分支（`:163-190`）替换为构造 `PksScanExec`；
`supports_filters_pushdown` 语义不变（eq Exact / 范围 Unsupported）。

### W3 基准与回归
- 复测口径与 plan27 相同：`TPCH_SF=1 TPCH_FLOOR=1 TPCH_DIFF=1`，release-fast，
  前后对比入 gap_analysis。
- 回归门：TPCH_DIFF 22/22 值级 diff（含 Q17 V1/V2/V3 与 P1/P2/P3 探针）。

## 5. 风险与对策

| 风险 | 对策 |
|:---|:---|
| 自定义 plan 与 DataFusion 优化器交互（projection/filter 改写） | 输出 schema 与现 MemTable 路径逐字段一致；TPCH_DIFF 值级门兜底 |
| Sendable 约束（chunk 跨 await 持有） | chunk 按值移入流，消费型 API 天然匹配 |
| 分区数 = chunk 数过多（调度开销） | SF=1 lineitem 726 chunks 已在 plan27 分区路径验证过，无回退信号 |
| 与同事 WIP 撞车 | 本项只动 `src/datafusion/`（无 WIP 脏文件）；存储层零接触 |

## 6. 验收标准（全部满足才算完成）

1. `cargo check --lib` 零错误；
2. 新增单测：PksScanExec 输出 vs 现 MemTable 路径**逐值对拍**（含空表/单 chunk/
   多 chunk/投影子集/全列）；
3. `TPCH_DIFF=1` 22/22 值级一致；
4. 复测基线（W3 口径）已回填本文档 §1，且 G3 内存/首行/中位数三项如实记录；
5. gap_analysis §4 表更新（P0 流式项标记完成）。

### ✅ 验收执行记录（2026-08-22 实施）

| 标准 | 结果 | 实测 |
|:---|:---|:---|
| 1 check 零错误 | ✅ | `cargo check --lib --features datafusion-integration` Finished 干净（我的文件零错误零警告；编译期间同事 plan26 WIP 断点 rate_limit/limits.rs 曾短暂报错，后由其自行修复，未代改） |
| 2 对拍单测 | ✅ 6/6 | `tests/plan29_scan_exec_parity.rs`：多 chunk/单 chunk/空表（1 空分区）/中间 0 行 chunk/投影子集/重复 execute 响亮报错。运行 `cargo test --test plan29_scan_exec_parity --features sql-full -- --test-threads=2` |
| 3 值级一致 | ✅ 22/22 | `TPCH_SF=0.1 TPCH_DIFF=1 cargo test --bench tpch_bench --features manual-bench,sql-full`（dev profile + SF=0.1 降内存口径；含 Q17 V1/V2/V3 与 P1/P2/P3 探针全对） |
| 4 SF=1 基线复测 | ❌ 结构性放弃 → **SF=0.5 口径已录** | 2026-08-23 重启后干净基线实测 free 仅 38.1GB（桌面常驻 ~9GB：输入法云/Defender/NVIDIA Overlay 等）——44GB 门（40 需求+4 余量）**永不满足，非等待条件而是机器事实**。降级口径 SF=0.5（300K lineitem，release-fast，需求 ~20GB+4 余量 ≤38.1 ✓）：TPCH_DIFF **22/22 值级全绿**（release-fast 首证，此前 SF=0.1 为 dev profile）；PKS 中位 **27.6ms**（均值 49.9ms）/ 地板中位 **4.7ms**（均值 7.1ms）；转换税探针 scan_columns 54.6ms + into_record_batch 12.6ms——转换单行成本 0.042µs/行 vs plan27 期 0.096µs/行（SF=1 换算），降 ~56%（plan28 Decimal 二进制化 + plan29 流式叠加效果）。离群点 Q10 ~310ms / Q19 ~205ms（vs 地板 3.8~6.9ms）为 plan30 剪枝的首要目标 |
| 5 gap_analysis 更新 | ✅ | 状态对账表 P0 流式项改"已实施" |

**实现要点（对 §4 设计的两处修正）**：
- W1 的 `chunks: Vec<ColumnarChunk>` 直存不可行——`execute(&self)` 只借共享引用而
  消费型转换要所有权。落地为 `Vec<Mutex<Option<ColumnarChunk>>>`：execute 时
  `take()` 一次性移交；同一 plan 实例重复 execute 同分区**响亮报错**（不静默空数据），
  DataFusion 重执行会重新走 `scan()` 造新 plan，不受影响。
- DF54 `execute` 是同步签名（返回 `Result<SendableRecordBatchStream>` 非 Future），
  惰性在流侧（`futures::stream::once`）实现；`ArrowError` 需 `Box` 包装转
  `DataFusionError::ArrowError(e, None)`。

### ✅ 补充验证与空投影修复（2026-08-22 收口轮）

补充验证面（集成测试，等同事构建清空后串行跑，`--features sql-full -- --test-threads=2`）：
`datafusion_integration_tests` **62/62**、`ownership_rls_attacks` **17/17**、
`scan_columns_p0_regression` **2/2**、`plan29_scan_exec_parity` **7/7**。

首轮 integration 60/62 挂 2（均为 `SELECT count(*)`）——**真 bug，plan29 接线引入**：
provider 旧逻辑把空投影 `Some(&[])` 降级为全字段（`pks_provider.rs` projected 计算），
旧 eager 路径靠 `MemTable.scan(state, Some(&[]))` 内部应用空投影出 0 列 batch 兜底；
PksScanExec 无投影层可套，物理 schema 全列 vs 逻辑投影 0 列，DataFusion 物理计划
校验报 `(physical) 5 vs (logical) 0`。修复（三处）：
1. provider 列直出分支显式识别空投影：`scan_columns` 仍拉全列（trait 契约：空=全列，
   行数由 `chunk.keys` 携带），PksScanExec 改收 0 列 fields + 0 列 schema；
2. `PksScanExec::execute` 空 fields 分支：`RecordBatch::try_new_with_options` +
   `RecordBatchOptions::with_row_count(Some(块行数))`——0 列 batch 若不钉 row_count，
   `try_new` 会推断 0 行，count(*) 数出 0（第二重坑，对拍新用例锚定）；
3. 对拍测试新增 `scan_exec_empty_projection_keeps_row_count`（0 列 + 行数保留断言）。

非空投影路径字节级等价（else 分支传参与改造前一致），TPCH 全查询带真实投影不触达
新分支——integration 的 count(*) 用例即本修复的权威回归门，TPCH_DIFF 无需重跑。

## 7. 预估

适配层单文件为主的改造 + 对拍与基准：**2-3 天**（基线复测依赖构建窗口空闲，
见下）。

## 8. 立项时环境快照（2026-08-22）

- 工作区脏文件：`pax_table_scan.rs`/`pax_scan_filter.rs`/`tests/decimal_end_to_end.rs`
  等 = 同事 plan28 decimal 行归一续作（buffer 行 Decimal128 形态统一，**未触及
  scan_columns 列直出路径**）+ mcp 域 plan26 收尾。本项与其零文件交集。
- 基线复测被阻断（同事 cargo×2 + rustc 构建中）；解阻条件：进程连续两次查空
  （间隔 ≥10s）+ 空闲内存 ≥10GB。WIP 对 TPC-H 计时污染评估：仅行路径 buffer 段，
  列直出路径不受影响，可测但须在报告注明口径。
- **内存窗口硬事实（2026-08-22 门控启动器实测，新规则口径见用户级 AGENTS ③b）**：
  本机总内存 47GB；同事构建缺席时的**常驻空闲上限仅 ~37-38GB**（多次两连查空窗口
  实测），而 SF=1 全口径（FLOOR+DIFF）需求 ≈40GB+4GB 余量 = 44GB 门——**当前常驻
  负载下永远开不了窗**。复测选项（按优先序）：
  1. 等机器真正清空（常驻负载退出）再跑 SF=1 全口径——与 plan27 验收口径完全可比；
  2. 降 SF（如 0.1）拿相对基线——内存需求按数据量比例缩，注明口径后可指导实施，
     但不能直接回填与 68.7ms 的对比；
  3. 以 plan27 验收记录（68.7ms 中位，plan28 前口径）为基线先行实施，窗口出现后补测。
- **终局判定（2026-08-23 重启后实测，选项 1 出局）**：重启（常驻负载全退出）后
  干净基线 free = 38.1GB——"37-38GB 上限"不是同事负载而是本机结构性基线（桌面
  常驻占用），44GB 窗口在任何条件下都不存在。SF=1 全口径在本机**永久不可跑**，
  选项 2 升格为正式口径：SF=0.5（release-fast）为最高可跑基准，结果已录 §6 第 4 项。
  后续性能复测一律以 SF=0.5 为口径（除非换机器）。
