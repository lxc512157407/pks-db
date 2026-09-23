# BATCH-34 审计登记册（B33 挂账区三可转项落地：数字真值 AND/括号逗号清单/布尔算术，2026-09-24）

- 基线 commit: 工作区（B33 合账 13032 ok / 796 err = 94.2% 之后）
- 触发: 用户"继续"——B33 挂账区中已解析可转的三项（数字真值 AND 23 /
  括号逗号清单 16 / 布尔算术 4）。

## 落地清单（全转换器侧，self-test 41/41）

| 编号 | 项 | 实现 | 战果 |
|---|---|---|---|
| 34-🟠-1 | 数字语境 AND → 三值 CASE（bool.slt 23 条 "Cannot infer common argument type ... Int64"） | `CASE WHEN x=0 OR y=0 THEN 0 WHEN x IS NULL OR y IS NULL THEN NULL ELSE 1 END`（MySQL 三值精确等价：任一 0→0；任一 NULL→NULL；否则 1）。判据=AND 一侧裸数字/NULL 字面量 | bool.slt 19→5 |
| 34-🟡-2 | **三层守卫**（转化自己撞出的） | ①比较式守卫：x 前随 `=<>!`/LIKE/IN 时是比较式右操作数不抠（`a=1 AND b=2` 误伤实锤修复）；②BETWEEN 守卫：语句含 BETWEEN 不转（范围连接词误伤修复）；③真值语境 `<>0` 化：IF(CASE..)/NOT(CASE..)/WHERE IF(..) 的 CASE/IF 返回数字，DF 要布尔——补 `<>0`（NULL 保未定） | 全量零误伤 |
| 34-🟠-3 | JOIN 括号内逗号清单 → CROSS JOIN（join_nested 16 条 "Expected: ), found: ,"） | `_paren_comma_list_to_cross`：括号/引号配平扫描，**顶层**逗号 → ` CROSS JOIN `（内层括号逗号=函数参数不动） | join_nested 16→0 |
| 34-🟡-4 | 布尔算术子式 → CASE 数字化（truth_value_transform 4 条 "Cannot coerce arithmetic Int64, Boolean"） | `3 + (not (a=1 is false))` → `3 + (CASE WHEN b THEN 1 WHEN NOT b THEN 0 ELSE NULL END)`（一层嵌套括号正则） | truth 4→0 |

## 战果

- **三核心文件**：bool.slt 23→5、truth_value_transform 14→0、join_nested 16→0
  （三文件 315/43 → 317/41 含级联微动）
- **101 合账**（两半口径，@all 挂死规避——见 B33 注记）：**13037 ok / 791 err = 94.3%**
  （B33 基线 13032/796；对 BATCH-13 基线 82.7% **累计 +11.6pp**）
- **双回归全绿**：pks-native **152/152 = 100%**；sqlite 659/1000 持平
- self-test 41/41；语料重生成两轮（中途守卫修复）

## 过程注记

1. **转化三层守卫全是跑批撞出来的**：首轮转化让 bool.slt 23→13 但制造 6 条新错
   （比较式右操作数被抠、BETWEEN 的 AND 被当逻辑 AND、CASE 数字进谓词位）——
   语义保持型改写的**误伤面必须在真实语料上验证**，self-test 单元形态不够。
   修复后 bool.slt 23→5（余 5 条 = `a is false` int 列真值判定 2 + `ifnull(not A,..)` 2 +
   `NOT(数字)` 1，DF 三值面深水，挂账）。
2. 三值语义的 CASE 等价式值得记录：MySQL `x AND y`（数字语境）=
   `任一=0→0；任一 NULL→NULL；否则 1`——`<>0` 化在 WHERE/IF/NOT 位保 NULL 未定。
3. @all 挂死规避常态化：全量验证固定用两半合账（30+71 文件），不再撞 B33 记录的
   组合特异挂死。

## 挂账

- bool.slt 残余 5 条（int 列 `IS FALSE` 真值 / `ifnull(not A)` / 裸 NOT 数字）——
  DF 三值判定面，需引擎侧 truth-value 支持，非转换可解
- 多表 UPDATE/DELETE（9 条，B33 挂账延续）：语义=JOIN 定向 DML，转化面大
  （UPDATE t2 SET..WHERE id IN (SELECT..) 需表别名/列级解析），性价比中——
  待下批或引擎侧
