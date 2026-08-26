# PKS-DB 与顶级数据库差距分析（TPC-H 视角，2026-08-14）

> 方法论：按用户要求——**不比 SQL 解析**（PKS-DB 强项不在解析器），比**正确取回数据的时间**。
> 口径：单机、冷缓存首次执行（含 DataFusion 计划构建），非 TPC-H 官方功率测试。

## ⚠️ 2026-08-20 更新：§5 需补第三例 + 结论反转

诊断测试（`just diag` / tests/scan_timing_diagnosis.rs）挖出**第三个静默数据丢失 bug**，此前误判为"旋转语义问题"：

- **tiered store 降级空壳块**（`src/storage/pax_backend/pax_table_tiered.rs`）：Hot 层超 64MB 预算 → `maybe_rebalance` 把块降级 Warm（`mem::take` 后空壳：row_count 保留、keys/deleted/columns 被取走）；读侧回提被 size-aware 门槛拒绝 → 空壳永存 → 列路径 `deleted.get(o).unwrap_or(true)` 整块判死 → **600K 行静默丢 71K**；行路径 `scan_rows` 越界 panic。
- **修复**（commit 45500fd3）：内存引擎不降级（根因）+ 持久化引擎读路径 force 回提 + 五条点查路径单块回提闭环。回归测试 `tests/tiered_scan_regression.rs` 2/2。
- **修复后实测（release-fast，600K 行）**：三方对账 scan_columns **600000** | 行路径 **600000** | count **600000**，**差 0**；分层计时：scan_columns 33ms（726 chunks）+ columnar→Arrow 80ms，Q1 端到端 88ms。此前归因于"双旋转语义"的丢行结论**作废**——是 tiered bug，不是旋转语义问题。

## 1. 本次实测（60 万行 lineitem = TPC-H 规范 SF=0.01）

| 指标 | 实测值 |
|:---|:---|
| 加载吞吐 | lineitem 600K 行 / 20.5s ≈ **29K rows/s**（DSQP Insert 批 1000） |
| 查询延迟分布 | 75ms（Q16）~ 1.4s（Q10/Q19/Q21），中位 ≈ **600ms** |
| 聚合正确性 | 19/22 查询返回非零真实行数；Q4/Q8/Q20 为数据生成器构造性 0 行（非引擎 bug） |
| Decimal128 | 全链路（写入→V3 编码→Arrow Decimal128→聚合）零错误 |
| JOIN 能力 | 5 表 JOIN（Q5/Q8）正常，531~754ms |

## 2. 与顶级数据库对比（公开可查数据，同数量级参照）

| 数据库 | SF=0.01~0.1 单查询延迟（公开数据/官方 benchmark） | 说明 |
|:---|:---|:---|
| **DuckDB**（嵌入式 OLAP 标杆） | 单查询 **~5-50ms**（SF=0.1 h2o.ai benchmark 全表聚合 <100ms） | 向量化 + 列存原生，进程内零拷贝 |
| **PostgreSQL**（OLTP 转型参照） | 单查询 ~100-500ms（SF=0.01 无索引全扫） | 行存 + 并行 seq scan |
| **ClickHouse**（列存标杆） | 单查询 **~10-80ms**（SF=0.1 聚合类） | 纯列存 + 激进预聚合 |
| **PKS-DB（本次实测）** | 单查询 **75-1400ms，中位 ~600ms** | PAX 列存 + Bitcask 热区行缓冲 + DataFusion |

## 3. 差距量化（诚实结论）

**查询延迟：约为顶级嵌入式 OLAP（DuckDB）的 10-30 倍，约与无索引 PostgreSQL 同量级或略慢。**

### 3.1 延迟构成（基于代码路径分析）

每次查询的实际执行链：
```
SQL → DataFusion 计划 → PksTableProvider.scan()
  → storage.scan/scan_projected（全表拉行到内存）
  → 逐行反序列化（V3/bitcask）
  → Row 转 Arrow RecordBatch（逐值 match）
  → MemTable（再拷贝一次）→ DataFusion 执行
```
瓶颈（按影响排序）：
1. **全量行→Arrow 转换**：scan 返回 `Vec<Row>`（行格式），再逐列重组成 Arrow——列存引擎本应直接输出列块，当前行/列格式来回转换，Q1 对 60 万行做 3 次 O(N) 重排。
2. **MemTable 二次拷贝**：`MemTable::try_new(schema, vec![vec![batch]])` 把数据又复制进 DataFusion 内存表，而非实现 `ExecutionPlan` 流式零拷贝。
3. **首次执行含计划构建 + 全表 scan 无 zone-map 剪枝**（谓词下推只减列不减行——行级过滤在 DataFusion 内存中做）。
4. Decimal 存储为字符串（`CompactValue::String("1234.56")`），每次 scan 都要 str→i128 解析。

### 3.2 写入吞吐

- **29K rows/s（DSQP Insert）**：已有更快路径——此前实测 ColumnarInsert rayon 并行 ≈ 数十万行/s、PAX 原生 bulk_insert 更高。**当前 TPC-H bench 走的是最慢的行写路径**，不代表引擎写入上限。

## 4. 缩小差距的路径（按 ROI 排序）

| 优先级 | 改进 | 预期收益 | 工作量 |
|:---|:---|:---|:---|
| P0 | `PksTableProvider` 实现流式 `ExecutionPlan`，绕过 MemTable 拷贝 | 消除 1 次 O(N) 拷贝 | 中 |
| P0 | scan 直接产出列块（PAX block → Arrow Array 零拷贝，跳过 Row 行格式） | 消除 2 次 O(N) 重排，Q1 类聚合预计 5-10 倍 | 大 |
| P1 | zone-map 谓词剪枝接 filter pushdown（已有 `zone_map` 字段标记） | 范围查询减行 | 中 |
| P1 | Decimal 走原生 i128 紧凑编码（替代 String） | 消除每次 scan 的字符串解析 | 中 |
| P2 | TPC-H bench 数据加载换 ColumnarInsert 路径 | 加载数十倍（仅基准口径） | 小 |

### 2026-08-22 更新（三）：§4 路径表状态对账（源码核验）

| 路径表原项 | 状态 | 依据 |
|:---|:---|:---|
| P0 零拷贝（PAX block → Arrow） | ✅ **plan27 完成**（938fc092） | 消费型 `columnar_chunk_into_record_batch` + `Buffer::from_vec` 移交；单项 80ms→57.9ms，TPCH_DIFF 22/22；对拍单测 `tests/arrow_conv_zerocopy_parity.rs` 7/7 |
| P1 Decimal 原生 i128 | ✅ **plan28 完成**（d5289c79 + 后续归一提交） | 块内原生 `TypedColumn::Decimal128`（写侧 `pax_table_write.rs:1126-1164` post-pass，带数值 zone map）→ 列扫直读（`pax_table_scan.rs:433`）→ `ChunkColumn::Decimal128` → `Decimal128Array` 原生快路径；聚合 i128 精确累加（`aggregate_helpers.rs`）。盘上/跨节点仍 canonical 字符串（有意取舍，只付一次 parse） |
| P0 流式 ExecutionPlan | ✅ **plan29 已实施**（`docs/plans/plan29-streaming-execution.md`） | `PksScanExec`（`src/datafusion/pks_scan_exec.rs`）惰性流式替换 MemTable 包装；对拍 6/6 + TPCH_DIFF 22/22（SF=0.1 口径）；SF=1 性能复测待空闲窗口（内存门，见用户级 AGENTS ③b） |
| P1 zone-map 剪枝 | ✅ **plan30 完成**（2026-08-23，`docs/plans/plan30-columnar-zone-map-pruning.md`） | **落点修正**：不是复活范围谓词下推（provider 侧有意不下推——低选择性范围下推会全表行化），而是列扫带谓词接口（`scan_columns_pruned`）+ pax 块级 zone map 剪枝，FilterExec 保持过滤权威。范围算子声明 **Inexact**（DF54 optimizer 会把 Unsupported 谓词挡在 scan.filters 之外）。SF=0.5 实测：中位 28.2→25.4ms（-10%）、**Q19 232.8→184.8ms（-21%）**、Q10 356.5→318.3ms；TPCH_DIFF 22/22（值级门抓出并修复 `ScalarValue::Decimal128` precision/scale 字段序陷阱——precision 误当 scale 使剪枝界失真 10^13 倍剪光全表）。**顺带修复生产 bug**：`hot_region.rs try_remove_if_no_readers` 无条目误判"有 reader"，`insert_many_binary` 批量路径 rotate 后 bitcask 永不清理（泄漏+全量重转） |
| P0 gather 税（新拆出） | ✅ **plan32 完成**（2026-08-23，`docs/plans/plan32-pax-zerocopy-arrow-sharing.md` §11 交付记录） | gather 54.6ms 中拷贝仅 ≈4-5ms，**~50ms 是逐行 live-index 间接**——税在"逐行"不在"拷贝"。已落：`TypedColumn` 10 变体 Arc 化 + `ChunkColumn` 5 个 Shared 变体（存储层 Arrow-free）+ 干净块零拷贝快路径（`shared_chunk_column`，脏块/热区尾块/罕见 backing 回退 gather）+ Arrow 侧 `Buffer::from_custom_allocation` Arc 直移交 + **W2.5 keys-only**（`scan_keys_pruned`：空投影 count(*) 列零接触）。**W3 决策改判 Route A（零改动）**：`ColumnBlock::set()` update 即 O(n) unfinalize 回 pending，脏列自然退出共享窗口。**实测（release-fast）**：gather 探针 SF=1（60 万行）scan_columns **54.6 → 3.0ms**（<10ms 验收线）；TPCH_DIFF SF=0.5 **22/22 值级一致**，中位 **25.4 → 16.4ms（-35%）**、均值 45.1 → 40.2ms，Q10/Q19 离群点持平（剩余瓶颈在 join/聚合执行非 scan，→ plan33 聚类候选）。事务回归门 `tests/plan32_txn_regression.rs` 4/4。e2e 抓到真 bug：`Arc::as_ptr` 指 Vec 结构头非元素数据（修复 `values.as_ptr()`）。旧匿名事务测试挂 = plan31 R2.1 fail-closed 设计行为非本项 |
| 后续候选 | ✅ **plan33 落地**（2026-08-23，`docs/plans/plan33-rotation-clustering.md` §10；08-24~25 追记见 §10 末节） | 旋转窗口聚类 v1 全链路：`PaxTable.cluster_by` + `rotation_cluster.rs` 排序器（bit-pattern 全序、索引化不搬 payload、Str 前置列/单块/null 过半安全降级）挂载 `register_binary_blocks` + `.pax` v3 尾 TLV 持久化（v2 兼容降级）+ `recluster_table` 存量重聚（唯一设键通道，O(全表) 人工触发，顺带压实删除行）。旋转吞吐门：10 万行 force 旋转聚类开/关 **+10.9% < 15% 门**；模块测试 60/60（对拍/删行不复活/zone 收缩量化：乱序 avg>40 → 聚类后 <1/4/U64 混合流）。**顺带挖出并修复 pre-existing 🔴：明文 LZ4/ZSTD 压缩列帧写读不对称**（`pax_io.rs try_write_compressed` 帧缺外层 data_count + 压缩体含 8B 头 vs 读侧帧），≥512B 列 payload 的表 flush 后 load 必挂——全仓只有 2 行小表测试从未触发压缩分支，生产明文压缩 .pax 自 P5 起不可读；修复后 None/LZ4 双口径往返门测试入 tests.rs 防复发。**另修复 pre-existing**：同事 plan34 S1-3 `pks-common` crate 漏声明 reqwest/calamine optional 依赖（开 datafusion-integration 即 E0433，default 面不触发）。TPCH_RECLUSTER=1 口径已加（load 后 lineitem 按 l_orderkey、orders 按 o_orderkey 重排再跑 22 查）。**SF=0.5 实测（08-24，release-fast）**：A 轮 baseline 22/22（~602s，Q10 254.7s/Q19 91.4s 大头）；B 轮两连爆抓出两真修——①`build_gen_i64_fast` 只认 I64，recluster 全表物化把 U64/I64 列块混流后 U64 行静默 null+清零（Q3/Q12/Q18 non-nullable 报错、Q9 行数漂移），已修+回归测试；②v1 整表 CompactValue 物化 30M×16 列 ≈16GB+ 峰值压死 47GB 机器（B#1 换页挣扎 3454s / B#3 无声 OOM），**改版两遍受界重建**（键列索引 ~1GB + 逐块 gather，峰值 ≈2× 表），60/60 验证过。顺手修同事 crate 迁移缺口三笔（pks-spatial postcard / pks-learned-index tracing+serde_json / pks-storage crypto-gm 漏转发 pks-bitcask）。B#4 干净 A/B + 门 #4/#7 数字待夜窗（白天禁 TPCH，2026-08-24 拍板）→ **08-26 凌晨实测**：SF=0.5 两次熔断（load ~35GB + recluster ~40GB 需求，本机余量不足）；降档 **SF=0.25 干净 A/B：82.9s→75.1s（-9.4%），Q10 -14.8%、Q11 -38.7%、Q12 -26.1%、Q1 -23.7%**，scan 型 Q6/Q14/Q16 无感，Q8/Q13/Q22 回退（噪声+局部性打散）；recluster 一次性 332.4s，40+ 轮回本——plan36 数据集天然聚类已覆盖该收益，RECLUSTER 口径价值收窄为受界性验证。SF=0.5 数字留待 40GB+ 机器。**门 #4 改判收口（08-26 用户拍板）：部分达标，降档 SF=0.25 实测为性能门最终口径** |
| P2 ColumnarInsert 加载 | ⬜ 未动 | `benches/tpch_bench.rs` 仍 DSQP Insert 行批（每批 1000 行）；**plan25 所有权禁触清单内**（`docs/plans/plan25.md:27`），动前须过所有权流程 |

> 基线注意：plan27 验收口径（PKS 中位 68.7ms / 地板 5.7ms / 探针 scan_columns 131.5ms +
> into_record_batch 57.9ms）为 **plan28 Decimal128 落地前**测量；plan29 实施前须按同口径复测。

## 5. 本次修复的正确性问题（比性能更重要）

上线前测试发现并修复两个**静默数据丢失** bug：

1. **`scan_projected` V3 格式全丢**（`src/storage/bitcask_backend/serialize/fast_scan.rs`）
   `deserialize_row_projected_opt` 无 FORMAT_V3 分支 → schema-aware 写入（默认路径！）的行在投影扫描中被 `_ => None` 静默丢弃 → **所有带投影的 SELECT 返回 0 行**（COUNT(*) 因无投影正常，极具迷惑性）。修复：新增 `fast_scan_values_v3_projected`（bitmap + field_types 按类型跳过/解码）。
2. **filter pushdown 谎报 Exact**（`src/datafusion/pks_provider.rs`）
   字符串列范围谓词（如 `l_shipdate <= '1998-09-02'`）声明 Exact 但存储层 `parse_numeric_op` 无法解析日期字符串 → 降级 `Eq(Null)` → 0 行。修复：非数值列范围算子返回 Unsupported 交 DataFusion 兜底。
3. **bench 静默吞错**：`let _ = db.execute(...)` 吞掉 RBAC PermissionDenied，TPC-H 曾跑在 0 行数据上。修复：super_admin scope + 断言失败即 panic。

回归测试：`tests/scan_projected_v3_regression.rs`（storage.scan vs scan_projected 行数一致 + String 范围过滤 + GROUP BY + Decimal 范围）。

## 6. 一句话结论

**正确性**：本次修复后查询结果可信（19/22 真实行数，3 个为生成器限制）；
**性能**：查询延迟约为顶级嵌入式列存的 10-30 倍，瓶颈在行/列格式转换与 MemTable 拷贝，不在 SQL 解析与 DataFusion 执行器本身——这两项 P0 改造后预期进入 2-5 倍区间。

---

## ⚠️ 2026-08-21 更新（二）：第 4 个静默正确性 bug——PaxBackend Decimal 列静默清零

统一口径重跑（修复 tiered 后）+ **新增 DataFusion 裸地板对照**挖出：

- **根因**：`pax_table_write.rs` `ColKind::from_field_type` 把 Decimal 归 I64 列 →
  decimal 字符串 `"250.00".parse::<i64>()` 失败 → `unwrap_or(0)` **静默清零**。
- **影响**：全表 Decimal 值变 0。TPC-H 中 Q11/Q15/Q18/Q22 行数与地板分叉
  （0/500/0/0 vs 1362/1/11/7）；Q1 等"通过"的查询数值实为 SUM(0) 假象。
  **此前"Q4/Q8/Q20 生成器构造性 0 行"的结论部分作废**——地板同为 0 的仅剩构造性一致。
- **修复**（b3f6ad21）：Decimal → Str 列（全链路字符串形态：JSON 写入/DSQP 读回/
  arrow_conv VarStr→parse_decimal_to_i128→Decimal128Array）。
- **修复后**：22/22 执行成功，Q11=1362、Q15=1、Q18=11、Q22=7，**4/4 与地板完全一致**。
- **适配层税新标尺**（同数据同 SQL，PKS 路径 vs DataFusion 裸地板）：
  地板中位 <1ms（Q1 2.3ms 为最大），PKS 中位 ~100ms——**差距约两个数量级**，
  瓶颈仍是行/列转换 + MemTable 拷贝（§4 P0 项不变，columnar→Arrow 80ms 为最大单项）。
- **方法论沉淀**：裸地板对照应成为 TPC-H 基准的**标配**（TPCH_FLOOR=1）——
  本 bug 由"PKS vs 地板行数 diff"直接暴露，无对照则静默错误结果不可见。
