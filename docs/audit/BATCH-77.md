# BATCH-77 登记册（B68：OR 链含子查询谓词树递归改写 + B75 定论修正，2026-10-15）

- 编号说明：语料批次内部代号 B68；对象 = B75 收官时定性为"DF 规划器深层限制"的 84 条残留
- 改动面：`crates/pks-datafusion/src/router/df_decorrelate.rs`（`rewrite_predicate_tree` 新函数 + 合取循环分派，单文件）

## 一、B75 定论修正（本批最重要的事）

上游调研（#16173/#16172/#16137/#22670 均无排期无认领）后，用户质疑"上游不做我们就没法做？"——
驱动对 B75 定论复核。产物级二分探针（L216 真样本 7 变体直喂 router）实锤：

| 二分事实 | 推翻的 B75 结论 |
|---|---|
| V0/V1（WHERE 含 OR-EXISTS）→ not implemented（**非 type_coercion**） | "44 条 type_coercion"是 gate 修复前中间态数据，gate 后已消失，归因时误并 |
| V2（去 WHERE）→ OK：同投影面（双 CASE 子查询+裸相关标量+ORDER BY 位置引用）全被改写救活 | "CASE 提升产物在真样本复杂组合下炸 DF"不成立 |
| V6 手写提升产物（最复杂形态）→ OK | "DF 规划器深层限制"定性错误 |

**真缺口 = "OR 链含子查询"单一形态下三波全弃改**：主族弃（WHERE 有子查询）、第二波弃
（flatten_and 只拆 AND，OR 整项 contains_subquery 后放弃）、第三波 gate 拦（防 B75 回归）。
语义标准（SQL-92）、SQLite 放行（B61 实证）、DF 能跑等价产物（V6 实证）——纯我方改写边界。

## 二、实现（`8159634e5`）

合取项顶层 `rewrite_one_where_conjunct` 返回 None 且 contains_subquery 时，不再整体放弃，
下钻 **`rewrite_predicate_tree` 谓词树递归**：

- AND/OR 节点递归两侧，重构 `({l} {op} {r})`
- Nested 穿透；`NOT (…)` 保留 NOT 在产物外层（布尔语义不变；NOT EXISTS 两形态由顶层管线处理）
- 叶节点分派：含子查询 → 既有 EXISTS/标量管线；无子查询 → `render_with_base_refs` 原样文本化
- 任何叶改不动（字符串字面量/未知形态）→ 整体 None → 诚实报错兜底不变

语义论证：EXISTS→`COALESCE(cnt,0)>0` 与标量子查询→CTE 引用均为**表达式替换**，
与所在布尔位置无关（AND/OR 只是容器）——LEFT JOIN 基座按行聚合，OR 位真值与 AND 位一致。

## 三、验收（`target/slt-ledger-b77-accept`，select1/2/3 全量）

| 文件 | q | pass | mismatch | exec_err |
|---|---|---|---|---|
| select1.test | 1000 | **1000** | 0 | **0** |
| select2.test | 1000 | **1000** | 0 | **0** |
| select3.test | 3320 | **3320** | 0 | **0** |

**5320/5320 全 pass，exec_err 84→0 清零，零 mismatch。** 三文件 100% 通过率。

测试：3 新端到端（L216 原句全量形态 / NOT+OR+标量混合 / AND-OR 深树双 EXISTS）+ 既有
subquery 全家 19 绿。

## 四、subquery 战役终账（四批，B61 预研 237 条）

| 批 | 波 | 战果 |
|---|---|---|
| BATCH-73 | W2 WHERE EXISTS/标量（合取位） | 153 条转 pass |
| BATCH-75 | W3 CASE 提升 | 零净收益（但回归修复与 gate 教训入册） |
| BATCH-77 | 谓词树递归（OR/NOT/任意布尔位） | 84 条清零收官 |

237 条 → 0。教训链闭环：B75 的"DF 深层限制"挂账结论被二分探针推翻——**挂账前先做产物级
二分**（改写产物直接喂 DF 看能不能跑），能跑就是自己的改写边界，不能跑才真是上游限制。
