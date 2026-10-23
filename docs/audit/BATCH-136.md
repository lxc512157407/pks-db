# BATCH-136：DECIMAL(38) 超域整数字面量 cast 显式化（plan54 §4.2④ 部分落地）

> 2026-10-24。用户指令四项处理的 Decimal/D6 联动项。D6 已拍板落定（字符串
> 协议），联动时点已到。

## 一、交叉验证

| 面 | 现状 |
|---|---|
| 溢出现象 | `delegation_semantics::s4_decimal_overflow_silently_widens` 已钉定（38 个 9 + 1 → 输出 f64 失真值 999…569） |
| 根因链 | DF decimal coercion：`DECIMAL(38,0) + Int64` 需 precision 38+20=58 > DECIMAL128_MAX(38) ⇒ fallthrough `numerical_coercion` ⇒ Float64（datafusion-expr-common-55 binary.rs:1520/1260-1273，Spark 同款规则注释） |
| 先例模板 | `rewrite_numeric_special_literals`（inf/NaN → Float64 降级，同文件族窄化改写器）——同款模式复用 |
| D6 状态 | 已拍板（plan54:223「接受」），联动时点到 |

## 二、实现

- 新改写器 `rewrite_decimal_overflow_literals`（`parser/rewrite_decimal_overflow.rs`）：
  **≥38 位裸整数字面量 + `::DECIMAL/::NUMERIC`**（大小写不敏感、可选精度声明）
  → `CAST(<literal> AS DECIMAL(38,0))::<原声明>`。窄化边界：37 位以下零动作、
  float 字面量（后随 `.`）/标识符（后随字母下划线）/字符串内容零动作。
- 挂 `PksSessionContext::sql` 改写链（numeric_special 之后，作用面不相交）。
- 效果：字面量侧 cast 显式化（不再依赖 coercion 推断）；delegation 新测试
  锁定链上生效。

## 三、不可会话实现部分（诚实升级为上游依赖）

**运算 coercion 拦截在 SQL 文本层不可达**：改写后 SQL 实测仍静默失真——
溢出点在 `DECIMAL(38) + 1` 的二元运算 coercion（58 > 38 ⇒ f64），任何
DECIMAL(38) 与整数的运算都触发，与字面量写法无关。可行修复只有：
a) DF 上游补丁（coercion 在 required_precision > 38 时返回 error 而非
fallthrough——正是 DF 社区 issue 跟踪的 PG 对齐语义）；
b) 升级 DF 等上游修复后重裁决。
结果出口嗅探（Float64 > 1e38 报错）会误伤合法 float 查询（random()/科学
计算），否决。plan54:241 处置列已更新为「部分落地 + 上游依赖」。

## 四、验证

| 测试 | 覆盖 |
|---|---|
| `rewrite_decimal_overflow` 单测 4/4 | 38+ 位改写 / 37 位与普通零动作 / float·标识符·字符串不误伤 / NUMERIC+大小写+精度声明 |
| `delegation_semantics::s4b_decimal_overflow_literal_cast_is_explicit` | 改写器在 sql() 链上生效 + 改写后可执行 |
| `s4_decimal_overflow_silently_widens`（不动） | 上游 coercion 行为继续钉定（升级后重裁决的哨兵） |
