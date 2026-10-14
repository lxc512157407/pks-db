# BATCH-73 登记册（B64：subquery 扩围第一波——WHERE 内 EXISTS/标量子查询改写，2026-10-15）

- 编号说明：语料批次内部代号 B64；修复对象 = BATCH-66 §二.3 侦察的 subquery 族 237 条（v6b 台账 ScalarSubquery exec_err）中的 WHERE 位两档（EXISTS 106 + 非相关标量 30 族）
- 改动面：`crates/pks-datafusion/src/router/df_decorrelate.rs`（B63 扩围）+ `route.rs` 接线一处

## 一、实现（两提交：`46733999a` 主体 + `e666094f2` 作用域断裂修复）

1. **WHERE 内相关 EXISTS** → rn 基座 count CTE + `COALESCE(cnt,0) > 0`（NOT EXISTS → `= 0`）。`NOT EXISTS` 实锚为 `Exists{negated:true}` 单节点（sqlparser 0.62），`UnaryOp{Not, Exists}` 防御性兼容。解析走 `parse_for_exists`（投影不要求聚合——`SELECT 1` 合法，语义只消费 WHERE 合取）。
2. **WHERE 谓词非相关整表聚合标量子查询**（`c > (SELECT avg(c) FROM t1)`）→ 常量 CTE + CROSS JOIN。仅无 WHERE 的整表聚合（有内表谓词的保持原报错）。
3. **作用域断裂修复（端到端探针实锚）**：WHERE 含子查询的语句主族弃改（设计如此），第二波若不接管投影位裸相关子查询，子查询文本原样透传会引用 `b.` 作用域外别名 → DF `type_coercion: Int64 is not Struct`（台账指纹从 ScalarSubquery 变 type_coercion 即此）。修复 = 第二波管线并入主族同款投影位改写（rn CTE + LEFT JOIN + COALESCE，`CorrelatedAggregate::parse` 主门槛不变）。
4. **CorrelatedAggregate 扩展**：`correlated: bool` 标志 + `parse_with/parse_for_exists` 双入口；非相关合取项（两侧均非外表引用）在 EXISTS/CASE 路径放行，投影位主族门槛原样（避免抢 DF 原生支持的活）。

## 二、验收（`target/slt-ledger-b73-accept`，select1/2/3 共 5320 查询）

- **exec_err：237 → 84（153 条转 pass，65%）**：select1 42→17 / select2 31→15 / select3 164→52
- **mismatch：全程 0**（零误值承诺保持）
- 84 残留终层 = 范围外形态：**CASE 内嵌子查询**（131 条主力，占绝大头）+ **OR 链子查询**（`EXISTS(...) OR c>d`——flatten_and 只拆 AND，OR 整体保守放弃，宁报错不误值）；无 type_coercion 残留（作用域断裂修复后该指纹清零）

## 三、测试（+8：6 where_subquery + 2 端到端探针；decorrelate 全家 10 绿）

- 形态分层 6 用例：相关 EXISTS 改写 / NOT EXISTS 语义 / 非相关标量常量 CTE / 非相关 EXISTS 不碰 / JOIN 外层不碰 / 无子查询不碰
- 端到端探针（`b63_df_probe_tests`，走真 router→DF 实跑）：简单形态 + v6b select3:716 完整形态（投影位+WHERE EXISTS 双改写）。`new_router` 提升 `pub(crate)` 供探针复用
- 探针方法论价值：单测（AST 层）绿 ≠ 端到端绿——type_coercion 这类 DF 规划期错误只有真跑才暴露

## 四、教训

1. **作用域断裂是文本改写管线的专属坑**：把子查询文本留在原地、只改外层 FROM 的改写，产物里子查询引用的别名在作用域外——AST 层单测全绿也拦不住，必须端到端探针。
2. **台账错误指纹变化 = 改写已生效的信号**：237 条第一轮验收"零变化"实为指纹已从 ScalarSubquery 换成 type_coercion——对拍残留数时必须连指纹一起对拍。
3. NOT EXISTS 在 sqlparser 0.62 是 `Exists.negated` 位不是 Not 包裹——AST 形态假设要用 `--nocapture` 探针实证，别凭记忆。
