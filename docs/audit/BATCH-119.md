# BATCH-119：plan66 S9 —— date 范围类恢复（FilterOp Str* 变体）＋ 同字段「标量 × 算子对象」AND 判冲突

> 2026-10-22/23。plan66 S9（生成扩面第二批）过程中实锤。§一 兑现 BATCH-104 §一
> 挂账的 retire_when；§二 由路由 pin 测试抓出（diff_bool.slt:355）。

## 一、date/text 列 DSQP 字符串范围谓词恒 0 行（🟠 静默空集 → 已修）

**现象**（BATCH-104 §一 挂账，retire_when 原文：FilterOp 增字符串范围变体）：
date 列 `f1 < '1997-01-01'` 等范围谓词在 DSQP 快路径面恒 0 行（B 面 DF
字典序正确），差分 date 族范围类整族不可断言，生成器暂裁。

**根因**：`FilterOp` 范围算子 f64 单态（Gt/Gte/Lt/Lte/Between），
`parse_numeric_op` 对非数字字符串字面量降级 `Between(NaN,NaN)` 永假
（fail-closed 不放行 NULL 行，但 0 行 ≠ 正确答案）。

**修复**（plan66 S9）：
1. `pks-common` FilterOp 新增 `StrGt/StrGte/StrLt/StrLte/StrBetween(String)`
   五变体（字典序语义；与 f64 变体完全独立——SIMD/GPU 数值 kernel 零扰动）；
2. parser：`parse_numeric_op` 非数字字符串字面量 → Str*（按 op_name 映射）；
   `parse_between_op` 双字符串界 → StrBetween（混合界仍降级 Eq(Null)）；
   `numeric_to_between` 支持 `$gte+$lte` 字符串互补对合并 StrBetween；
3. eval 链三处消费：`pks-common backend_utils::filter`（eval_filter_op +
   行过滤内联臂）、`pks-executor compound::helpers` value_matches_filter_op。
   非字符串行值（数值/NULL/容器）恒 false——fail-closed 方向与
   Between(NaN,NaN) 一致；
4. SIMD 快路径 `scan_kernels` 兜底 `_ => None` 天然回退行级（i64 SIMD 不可
   承载字典序），注释显式登记。

**影响面**：date 族范围类谓词恢复入差分语料（diff_date 151 query，范围/
区间类 46 处）；text 族仍裁（VARCHAR 字典序受 collation 影响，字节序 ≠
语言序——另行评估，宁缺毋滥）。

**回归锚**：
- 单元：`parse_str_range_ops_s9`（pks-common parser tests——$between 双字符串
  界 / $gte+$lte 合并 / 混合界不合并）；`str_range_operators_lexicographic`
  （pks-executor compound——字典序 / StrBetween 边界 / 非字符串恒 false）;
  旧锚 `parse_numeric_op_string_coercion_and_mismatch` 按新契约更新
  （非数字字符串不再永假，数组/bool 仍永假）;
- 语料：`corpus/pks-native/differential/diff_date.slt` 150/150（双通道）。

## 二、同字段「标量 × 算子对象」AND 整条拒交 DataFusion（🟠 双通道退化 → 已修）

**现象**（路由 pin 实锤，`tests/dualpath_route_pin_tests.rs:149`）：
`SELECT f1 FROM BOOLTBL1 WHERE f1 IS NOT NULL AND f1 = TRUE`
（diff_bool.slt:355 A 记录）被 translator 拒绝，错误
"conflicting filter on field f1, falling back to DataFusion"——A 侧本应走
DSQP 快路径却静默回退 DF，与 B 侧同路，双通道语料退化成单通道。

**根因**：`crates/pks-sql-compat/src/translator_filters/entry.rs`
`merge_fragments`：`IS NOT NULL` 产算子对象 `{"$is_null": false}`，`= TRUE`
产**标量** `true`（等值用裸值，范围用对象）；合并时 (对象, 标量) 落 `_`
冲突臂 → Err。而 parser 侧 `match_object_operator` 早已支持跨类别多算子
AND 合成 `AllOf`（2026-10-04 SLT commute 修复）——拒绝已无必要。

**修复**：`merge_fragments` 增两臂「(对象, 标量) / (标量, 对象)」——标量按
`$eq` 归一后并入算子对象（`{"$is_null": false, "$eq": true}`），AND 语义由
parser AllOf 承载；重复 `$eq`（标量 × 标量，如 `col=9 AND col=9`）仍 Err
交 DataFusion（对象无法表达两条 $eq 的 AND）。

**契约变更登记**：S9 前 `col = 9 AND col <= 7` 走 Err→DF（SLT between/1
实锤的防丢条件策略，当时跨类别 AllOf 尚未落地）；S9 起该类组合合并入快
路径，不再有丢条件风险。旧测试 `test_filter_eq_plus_range_errs_to_datafusion`
按新契约改为 `test_filter_eq_plus_range_merges_as_and`（合并产物断言 +
重复等值仍 Err）。

**回归锚**：`test_filter_is_not_null_and_eq_scalar_merges`（pks-sql-compat
translator tests——两方向合并）；路由 pin 全量复验（330 对）。

**验证**（2026-10-22/23，本机）：
- date 差分 150/150；**五族差分 660/660（mismatch 0，最终 `$and` 修复版
  runner——bool 互斥等值类 A 侧走 `$and` 端到端对拍）**；variant
  173/173（merge 改动零回归）；
- `pks-common --lib protocol_types::filter` **44/44**（含 Str 范围解析 +
  `$and` JSON 解析锚）；`pks-sql-compat --lib --features sql-compat
  translator_filters` **29/29**（含 §二 两方向合并/幂等/`$and` 锚）；
  `pks-executor --lib compound` **52/52**（含 `and_branches_intersection`）；
- `dualpath_route_pin_tests` **绿（330 对）**——translator 全接受，A 侧
  无静默回退（S9 前 diff_bool 两处此测试红）；
- `cargo check --lib` 全链绿（修复窗口内）。
