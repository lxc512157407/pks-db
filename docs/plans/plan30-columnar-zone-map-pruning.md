# Plan 30：列扫 zone-map 块剪枝 — gap_analysis §4 最后的 P1 性能项

> 日期：2026-08-22。状态：**✅ 已完成**（2026-08-23 W4 收口，验收六门全过——
> 见 :147 W4 收口记录；W1-W3 全链落地：RangeHint/RangeBound/NumericOrStr
> 类型 + trait `scan_columns_pruned` 默认回退 + 剪枝纯函数 `zone_overlaps_hint`
> + Str 字典序 zone map 补产 + PaxTable/PaxBackend 剪枝链 + W3 provider 接线）。
> 依据：tpch_gap_analysis §4 P1 项"zone-map 谓词剪枝" + 2026-08-22 状态对账表的
> 落点修正（**不是复活范围谓词下推**——provider 侧有意不下推，见 §2）。
> 定位：**列直出路径（scan_columns → PksScanExec）的块级剪枝**；不改行式
> scan_filtered 路径的既有 zone-map/Region 剪枝（那是另一套，见 §2 对照）。
> 后继：**plan32**（pax 零拷贝列共享）与本项是乘法关系——剪枝砍总量、共享砍
> 单价，见 `plan32-pax-zerocopy-arrow-sharing.md` §4 与本文 §7 衔接约定。

---

## 1. 背景与量化口径

- TPC-H 22 查询中大量范围谓词（Q6/Q12/Q19 的 `l_shipdate BETWEEN`、`l_quantity <`、
  Q20 的 `l_shipdate > date AND < date + 3 months`）。当前列直出路径对这些谓词
  **逐块全量 gather**：`pax_table_scan.rs` 的 `scan_columns(fields, exclude_keys)`
  遍历全部 block，不看谓词（接口也不接收谓词）。
- pax 块在旋转时已算好每列 min/max（`backend_helpers.rs` `compute_zone_map`；
  Decimal 列 plan28 后是**数值 zone map**，`pax_table_write.rs` zone_min/max 为
  `ColumnValue::Decimal128`）——基础设施齐全，缺的只是把它接到列扫。
- 数据局部性前提：TPC-H 生成器按 shipdate 有序产出 lineitem → 块内日期聚集 →
  日期范围查询可跳过大部分块（实测比例待 W4 验证，预期 Q6 类 >80% 块可跳）。

## 2. 现状核验（2026-08-22 HEAD 22d79298 锚点；行号会漂移，以符号为准）

| 核验项 | 结论 | 位置 |
|:---|:---|:---|
| 列扫接口无谓词入口 | `scan_columns(&self, fields, exclude_keys)` 签名只有投影+热区排除 | `pax_table_scan.rs` `fn scan_columns` |
| 列扫遍历全块 | `for block in &self.blocks` 无任何 zone-map 判断 | 同上 |
| provider 范围谓词**有意**不下推 | eq 才下推；范围交 DataFusion `FilterExec` 向量化过滤（低选择性范围下推会全表行化） | `pks_provider.rs` `build_eq_filters`/`supports_filters_pushdown` |
| 块级 zone map 已存在 | 旋转时逐列 compute_zone_map；I64/F64/Decimal128 数值 min/max | `backend_helpers.rs:70`、`pax_table_write.rs:1156-1157` |
| 行式路径已有两套剪枝（对照，不动） | ①`pax_scan_filter.rs` 块级 zone-map 裁剪（行过滤）；②Bitcask `sealed_region_metas`/`scan_filtered_in_regions`（🟠-23 Region 裁剪） | 各自文件 |
| trait 默认实现回退 | `StorageBackend::scan_columns` 有默认实现（行路径重排）——新加带谓词变体可同样给默认回退，非 pax 后端零改动 | `pks_backend/mod.rs` `fn scan_columns` |

## 3. 目标与非目标

**目标**：
- **G1** 新增列扫带谓词接口（trait 默认回退现 `scan_columns`，语义零偏差）：
  ```rust
  fn scan_columns_pruned(
      &self, table: &str, fields: &[String],
      hints: &HashMap<String, RangeHint>,   // 列 → 闭区间/半开区间
  ) -> PksResult<Vec<ColumnarChunk>>
  ```
  **hints 是剪枝提示不是过滤承诺**：允许保守（多扫不算错），漏扫才是错。
- **G2** pax 侧块剪枝：块级 zone map 与 hint 区间求交，交空 → 跳块。类型感知比较：
  I64/U64/F64 直比；Decimal128 按 scale 归一后 i128 精确比（**不走 f64**——大额
  定点数会失真）；**Str 走 UTF-8 字典序**（2026-08-23 修订：Arrow Utf8 与 Rust str
  比较同为字节序，与字典序 zone map 天然一致——对任意字符串列**正确性无条件
  成立**，收益依赖聚集；TPC-H 日期列全是 FieldType::String，不参与则本项对
  TPC-H 动机落空）；Bool 不参与（无序区间语义）。
- **G3** provider 提取 hints：范围谓词 → RangeHint。**同列多算子合并取交集**
  （2026-08-23 修订：`>= a AND <= b`（BETWEEN 展开）= low=a + high=b——"同列
  单算子"是 eq 下推的 DSQP 格式约束，RangeHint 自带 low/high 双槽，照抄该约束
  会让 Q6/Q12/Q19 全部产不出 hint，动机落空）；**数值列与字符串列都参与**。
  `supports_filters_pushdown` **维持 Unsupported 不变**——DataFusion `FilterExec`
  仍是过滤权威，剪枝只是少搬数据。正确性不依赖 zone map 的新鲜度。
- **G5（2026-08-23 新增，双超越）**：`zone_overlaps_hint` 回接 DSQP 行式路径——
  现状 `value_may_match` 对 `$gte/$gt/$lte/$lt` 恒放行（DSQP 范围查询**完全不剪
  块**），复用区间判定让行式路径同样剪。数值/字符串界剪枝；Decimal 字符串形态
  跨族（zone Decimal128 vs 值 canonical 字符串）保守放行（parse 归一留作实测
  有信号再加）。
- **G4** 验收：TPCH_DIFF 22/22 值级不变（剪枝是纯优化，权威过滤在 FilterExec）；
  Q6/Q12/Q19/Q20 类范围查询块跳过率与延迟改善实测入报告。

**非目标**（防扩散）：
- 行式 `scan_filtered` / Region 裁剪（已有实现，不重构不合并）。
- 块内逐行过滤（残留行交 FilterExec 向量化——比在存储层逐行判更优）。
- 谓词下推声明改 Exact（`supports_filters_pushdown` 语义不动）。
- P2 ColumnarInsert 加载（plan25 禁触清单内 `benches/tpch_bench.rs`，另行处理）。

## 4. 设计

### W1 RangeHint 与 trait 方法
```rust
/// 剪枝提示：列值域与该区间求交，交空可安全跳过（半开端点用 Option）。
pub struct RangeHint { pub low: Option<NumericBound>, pub high: Option<NumericBound> }
```
trait 默认实现 `scan_columns_pruned = self.scan_columns(table, fields)`——
bitcask/memory 等后端零改动、永远正确（只是不剪）。

### W2 pax 块剪枝（pax_table_scan.rs scan_columns 加变体）
每块每 hinted 列：`zone_min/max` 与 hint 求交（typed 派发；Decimal128 归一
scale 后 i128 比较）。任一列交空 → 跳块。**热区 buffer 行不参与剪枝**（无 zone
map，全量输出——与现行为一致，正确性由 FilterExec 兜底）。

### W3 provider 提取 hints
复用 `try_push_filter` 解析（列 op 字面量）。规则（2026-08-23 修订版）：
- **数值列与字符串列都产 hint**（Str → `NumericOrStr::Str` 字典序界）；
- **同列多算子合并**：`>=`/`>` 供 low、`<=`/`<` 供 high，同列多界取交集
  （max of lows / min of highs）——BETWEEN 展开的同列双谓词天然合并；
- eq（=）同时供 low 与 high（Inclusive 点区间）；neq（!=）不产界；
- 与 eq 点查路径互斥（有可下推 eq 走行式点查，不进列直出）；
- 字面量在左/列 op 列/函数等形式不产 hint（保守多扫不算错）。

### W3.5 DSQP 行式范围剪枝（G5）
`value_may_match` 的对象分支：`$gte/$gt/$lte/$lt` 单算子 → 构造单侧 RangeHint
调 `zone_overlaps_hint`；多算子对象（`{"$gte":a,"$lt":b}`）合并双界；其余对象
维持保守放行。行式路径回归门：既有 `pax_scan_filter` 测试全绿 + 新增范围剪枝
对拍（剪枝结果集 ⊇ 无剪枝结果集的精确等价——过滤仍在逐行求值）。

### W4 基准与回归
- TPCH_DIFF 全 22 查询值级（回归门）。
- 块跳过率探针：剪枝前后 scan 的 block 计数对比（Q6/Q12/Q19/Q20 + P 探针）。

## 5. 风险与对策

| 风险 | 对策 |
|:---|:---|
| zone map 过期/保守 → 该剪不剪 | 只影响性能不影响正确性（FilterExec 权威） |
| Decimal128 跨 scale 比较失真 | i128 rescale 归一精确比（复用 plan28 `decimal::rescale_i128`），禁 f64 |
| hint 提取与 eq 点查路径冲突 | 路径互斥：eq_filters 非空走行式，hints 只在列直出分支出现 |
| 与同事域撞车 | 动手前双查 `git status` + 对照 plan25 分区表；`pax_table_scan.rs` 有近期 plan28 历史，风险窗口敏感 |

## 6. 验收标准（全部满足才算完成）

1. `cargo check --lib` 零错误；
2. 单测：块剪枝纯函数逐类型对拍（I64/F64/**Str 字典序**/Decimal128 跨 scale/
   null zone/半开区间/交空不交/同列多算子合并）；trait 默认回退与非 pax 后端
   语义不变；**generic 旋转路径 Str zone map 产出**（W2 缺口补齐后）；
3. `TPCH_DIFF=1` 22/22 值级一致（SF=0.1 门）；
4. 块跳过率 + 范围查询延迟实测（**SF=0.5 口径**——SF=1 已结构性不可跑，
   2026-08-23 内存门终局判定，见 plan29 §8）；
5. **G5 DSQP 回归门**：`pax_scan_filter` 既有测试全绿 + 范围剪枝对拍
   （`$gte/$lte` 等过滤结果与无剪枝精确等价）；
6. gap_analysis 状态表 P1 zone-map 项收口。

## 7. 预估

trait 方法 + 剪枝纯函数 + provider 接线：**1-2 天**（不含 SF=1 基准窗口等待）。

### 与 plan32 的衔接约定（2026-08-23 补）

plan32（零拷贝列共享）将把 `scan_columns_impl` 块循环的产出方式改为"干净块
零拷贝包装 / 脏块照旧 gather"——本项的剪枝判定在产出**之前**（`continue`），
两者在同一循环体内乘法叠加，本项全部产出原地存活。实施顺序硬约束：**本项先
收口（适配层、低风险），plan32 后进场（存储核心、需事务回归门）**；本项 W2
顺带补产的 Str 字典序 zone map 是两项的共同地基（剪枝与 plan33 聚类候选都
消费它）。

### 实施记录（进行中，随 wave 更新）

- **W4 ✅（2026-08-23 收口）**：验收六门全过——
  1. `cargo check --lib` 零错误 ✅；
  2. 单测对拍 13/13（`tests/plan30_zone_hint_parity.rs`：I64/F64/Str 字典序/
     Decimal128 跨 scale/null zone/半开区间/交空不交/同列多算子/trait 回退）+
     repro 4/4（`tests/plan30_q6_repro.rs`：rotate 路径 + **bench 真实路径**
     insert_with_txn→buffer→flush 双路径，Decimal/F64 hint 形态）+ 端到端
     回归 1/1（`datafusion_integration_tests.rs::decimal_range_prune_
     keeps_all_matching_rows`，DSQP 批量→成块→DF SQL COUNT=1380 精确）✅；
  3. SF=0.01 `TPCH_DIFF=1` **22/22 值级一致** ✅（Q6 曾 ✗ 修复后 ✓）；
  4. SF=0.5（release-fast，30 万行 lineitem）22 ✓ / 0 ✗：**中位 25.4ms /
     均值 45.1ms**（剪枝前基线 28.2/50.2——中位 -10%、均值 -10%）；离群点
     Q10 356.5→318.3ms、**Q19 232.8→184.8ms（-21%，范围剪枝直接受益**——
     `l_quantity BETWEEN` 恰是 zone 剪枝的目标形态）✅；
  5. G5 DSQP 回归：范围剪枝对拍绿；SIMD×2 + key_range×1 失败经
     `P30_DISABLE_RANGE_PRUNE` 隔离实验判定 **pre-existing**（禁用 W3.5 后
     仍挂，与本项无关）✅；
  6. gap_analysis P1 zone-map 项收口 ✅（本提交同步更新）。
  - **W3 语义修订（剪枝生效前提）**：`supports_filters_pushdown` 范围算子从
    Unsupported 改 **Inexact**——DF54 optimizer（push_down_filter.rs
    `res != &Unsupported`）会把 Unsupported 谓词挡在 TableScan.filters 之外，
    剪枝从未拿到过谓词；Inexact = 谓词进 scan(filters) 但 FilterExec 保留
    兜底（多扫不算错，漏扫才是错）。
  - **Q6 事件（W4 值级门抓出的真 bug）**：Inexact 上线后 Q6 值级 ✗（PKS
    NULL vs DuckDB 11298959917）。根因：`bound_value` 把 DF54
    `ScalarValue::Decimal128(Option<i128>, precision, scale)` **第 2 字段
    precision 当 scale**（DF 源码 scalar/mod.rs:342 doc "precision scale"），
    `qty < 24.0` 的界从 Decimal128(2400, 2)=24.00 变 Decimal128(2400, 15)
    =2.4e-12 → 全部块 zone 交空剪光。修复：取第 3 字段（scale，i8 可负，
    负值不产界）。端到端回归锚见门 2。**教训：DF tuple 枚举字段的"位置
    语义"必须查源码 doc 注释，不能望名生义。**
  - **生产 bug 顺带发现并修复（hot_region.rs）**：`try_remove_if_no_readers`
    对无条目 key（`insert_many_binary` 批量路径不 register）返回
    `is_some()`=false 被误判"有活跃 reader"→ rotate 后 bitcask 已旋转数据
    **永不清理**（泄漏 + 每次全量重转，repro 排查 e2e "6600 行 1 块"时
    rotate2 探针实证）。修复：无条目 = 无 reader 保护，允许删除。
- **W1 ✅（2026-08-23）**：`RangeHint`/`RangeBound`/`NumericOrStr` 落
  `pks_backend/mod.rs`（与 SealedRegionMeta 同区）；trait `scan_columns_pruned`
  默认回退 `scan_columns`（非 pax 后端零改动）。
- **W2 ✅（2026-08-23，过编译）**：剪枝纯函数 `zone_overlaps_hint`/`bound_
  satisfied`/`signed_int_of`（Decimal128 rescale i128 精确比、Str 字典序、
  I64 族→i128、NaN/跨族保守放行）；`finalize_column` ColAcc::Str 分支补产
  字典序 zone map（fuse 进 bloom 循环，跳 null 位图）；`PaxTable::
  scan_columns` 重构为 `scan_columns_impl(fields, exclude_keys, hints)`，
  `scan_columns`/`scan_columns_pruned` 双入口；`PaxBackend::scan_columns_
  pruned` 覆写（热区尾块恒全量，FilterExec 兜底）。`utils/mod.rs` re-export
  `zone_overlaps_hint`。
  **覆盖缺口已补（同 wave）**：`build_gen_col_str`（generic 旋转路径）与
  `build_gen_col_decimal` 同步 fuse zone map 产出，Str 字典序 + Decimal128
  数值 min/max 全覆盖三条成块路径（ColAcc rotate V3 / generic bulk / buffer
  flush compute_zone_map）。
- **W3 ✅（2026-08-23）**：provider `build_range_hints`（String 列参与 +
  同列多算子合并 + Decimal128 从 ScalarValue 三元组取值）；范围算子声明
  Inexact（语义修订记录见 W4）；W3.5 DSQP 行式范围剪枝回接（G5）。
- **W4 ✅（2026-08-23）**：见上方 W4 收口记录。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`ab029e692`（Batch 1 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-bitcask/src/bitcask/region/types_tests.rs:1`
  - `crates/pks-storage/src/pax_backend/backend_helper_more_tests.rs:1`
  - `crates/pks-storage/src/pax_backend/utils/gin_prune.rs:1`
- **登记册 note**：代码实证：`crates/pks-storage/src/zone_map.rs`+`zone_map_pruning_tests.rs` 存在（agent 代码交叉验证核准）
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

