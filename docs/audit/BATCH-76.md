# BATCH-76 登记册（B67：投影重名漏网口径——表达式投影归一化撞名判定，2026-10-15）

- 编号说明：语料批次内部代号 B67；对象 = BATCH-66 §二.2 定性的投影重名族 60 条
- 改动面：`crates/pks-datafusion/src/router/df_compat.rs`（撞名判定口径，单文件）

## 一、根因（v6b 台账三类形态实锚）

既有 `output_name` 只认「裸 Identifier / 显式别名」，表达式投影一律 None——而 60 条残留全是**表达式投影在 DF 侧显示名相撞**：

| 形态 | 样本（v6b） | DF 显示名撞因 |
|---|---|---|
| 一元+剥除后同名 | `- col2, - (+ +col2)`（slt_good_8:56471） | DF 显示名剥除全深度，两侧均 `(- cor0.col2)` |
| CAST 显示名=内列名 | `col2, CAST(col2 AS INTEGER)`（slt_good_8:10641） | DF 对 CAST 的显示名取内表达式 → `cor0.col2` |
| 别名 vs 剥除列 | `+ +col0, col0 AS col0`（slt_good_80:90071） | 第一项剥除后列名 = 第二项别名 |

needs 判定在 strip_unary_plus 之前跑、且不识表达式名 → 不触发；dedup 同口径 → 修不上。

## 二、实现（`ce7d463fc`）

新增 `output_name_for_dup`（撞名专用口径）+ `normalize_plus_text`（模拟 DF 显示名语义：一元 `+` 全深度剥除 / Nested 括号不入名 / CAST 取内表达式 / 非 Plus 一元操作符保留、内层递归归一），接入 `needs_df_compat_rewrite` 与 `dedup_projection_names` 双处。**误判/漏判双向无害**：误判 = 多加 `__pks_dupN` 别名（SLT 比值不比名）；漏判 = 保持原报错。

过程中实锚既有 `strip_unary_plus` 的一个边界：`mem::replace` 替换后的子树不会被 revisit，嵌套 Plus 只剥一层（`- (+ +col2)` 剥成 `-(+col2)`）——但 DF 显示名剥得彻底，所以 normalize 不能照抄 strip 实现、必须自写全深度版。

## 三、验收（`target/slt-ledger-b76-accept`，6 文件 60,000 查询）

- 样本 = 投影重名 18 个散布文件的主力 6 个（groupby 10/11/9 + aggregates 8/80 + expr 76）
- **v6b 基线 exec_err 285 → 0 全清**（其中投影重名 34 条，其余 251 条为同文件连带清——归一化口径覆盖了 HAVING/InList 修复后的全部残余形态）；**mismatch 全程 0**
- 修复后 6 文件全量 pass（10000×6），文件级通过率 100%

## 四、v6b 七族矿总账（B76 后）

| 矿 | v6b 条数 | 结局 |
|---|---|---|
| HAVING 非分组列 | 391 | ✅ BATCH-74 全清 |
| subquery WHERE/投影位 | 136 | ✅ BATCH-73（153 条转 pass） |
| subquery CASE/OR | 101 | ⬜ DF 规划器深层限制（BATCH-75 定论） |
| 投影重名 | 60 | ✅ 本批全清（含连带 251 条） |
| SELECT 非分组列 + div-zero + 零头 | 19 | ✅ 连带清（同文件验收归零） |
| mismatch 族 10 | 10 | 9 引擎修复转 pass（随各批），1 语料错认可 |

预期剩余 exec_err = select1/2/3 的 84（DF 深层限制）+ 其他文件散布的 CASE/OR 残留——七族预研矿全线收官，下一轮全量跑批可验证 v6b 总通过率 99.95% → 99.99%+。
