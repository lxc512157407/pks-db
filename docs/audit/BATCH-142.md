# BATCH-142：MySQL 方言五缺口清偿（BATCH-140 分类账 A 类全清）

> 2026-10-25。BATCH-140 七缺口中可文本改写清偿的五件一次做完（mywire
> 前端 dialect_rewrite.rs 多规则引擎）；剩 2 件定性移交（见 §三）。

## 一、五缺口修复实况（对拍值全部与真 MySQL 8.0.46 一致）

| # | 缺口 | 改写 | 锚（harness/单测） |
|:-:|:---|:---|:---|
| 5 | `a DIV b` 不解析 | `TRUNCATE(a / b, 0)`（朝零截断；`-7/2→-3` 实测对齐） | div_rewritten |
| 6 | `1<2<3` 比较链 | `CAST((1<2) AS INTEGER)<3`（布尔当 1/0 续比；链头=链左操作数+头操作符+第二操作数括号化） | comparison_chain_rewritten |
| 3 | `'x' 'y'` 只取首段 | 相邻同型引号合并 `'xy'`（引号体字节区间搬运） | adjacent_literals_merged |
| 7 | `EXTRACT(YEAR FROM d)` 报 read_csv | `YEAR(d)`（MONTH/DAY 同；HOUR 等未收编原样透传） | extract_rewritten |
| 4 | `'5'+'4'` Utf8 算术拒收 | `COALESCE(TRY_CAST(s AS DOUBLE),0)`（MySQL 数值化全语义：`'3x'+1=3→0+1`？——实测 `=3` 前缀解析 3；`'abc'=0`、`''=0`；串+串比较字典序**不改**） | string_numeric_coercion |

- 前置规则复用：BATCH-140 的 LENGTH→octet_length（总入口六规则串联：
  拼接→EXTRACT→DIV→隐转→比较链→LENGTH）。
- 架构沉淀：`operand_left/operand_right` 操作数边界工具（括号组/函数
  调用/串/一元前缀/数字字面量含小数指数）——DIV 与比较链共用。
- **坑记档**：①改写器逐字节 `push(c as char)` 会把 UTF-8 拆成 Latin-1
  （两处单测抓出，统一改字节区间搬运）；②mywire exe 被运行中进程锁时
  cargo build 报 os error 5 假成功——改 bin 必先杀净进程。

## 二、验证

- 单测 dialect 组 8/8；mywire 全量 59/60（唯一失败 stmt_prepare_execute_select
  **stash 对照实锤预存**——score 列空串 vs 75.0，与本批无关，移交）。
- harness 终态 **PASS=10 / FAIL=2 / SKIP 1+3**（首轮 5/7）。
- 真链路锚（全与 MySQL 一致）：`10 DIV 3=3`、`EXTRACT(YEAR..)=2026`、
  `'x' 'y'=xy`、`1<2<3=1`、`'5'+'4'=9`、`'3'+'x'=3`、`'5'=5/'abc'=0/=1`、
  `'  7 '=7`。

## 三、移交（2 FAIL 定性 + 1 预存）

1. **`10/4=2.5000` vs `2`**：MySQL `/` 产 DECIMAL（精度随 sql_mode），
   DF 产整数除。对齐需 DECIMAL 类型系统支持（影响全部除法路径，风险
   大），单独立项；登记为 MySQL 平替已知差异。
2. **字符串函数场景 `12/6`**：BATCH-141 引擎 bug（upper/concat × 长度
   函数同句多字节串膨胀）投影，非本批。
3. **stmt_prepare_execute_select**：score 值空串 vs 75.0，stash 对照实锤
   预存（同事域；占位符插值路径列值编码）。

## 四、边界（诚实面）

- 隐转仅收编**串字面量**参与算术/比较的形态；**Utf8 列** vs 数值需
  catalog 感知的列级改写（BIT 桥同款通道，另批）。
- 比较链仅处理裸链 `a<b<c`（嵌套在括号组内的链随组改写，深嵌套形态
  未穷举）。
- `10/4` 的 DECIMAL 口径、sql_mode 语义不在文本层。

## 五、另批收讫：Utf8 列隐转（2026-10-25 同日补做）

§四第 1 条"另批"当日清偿。新增 `rewrite_string_column_coercion(sql, str_cols)`
（dialect_rewrite.rs）：算术/比较操作符邻接的 catalog String 列包
`COALESCE(TRY_CAST(col AS DOUBLE),0)`；挂 `exec::execute()`（全局链之后，
连接态 catalog 感知——镜像 BIT 桥 `rewrite_bit_arith_text` 三步消歧：
FROM 表提取 → FieldType::String 列并集 − 非 String 列 → `col`/`表.col`
双形态展开，无引用表回退全库口径）。

- **对拍实锚（WSL 8.0.46 基线，全对齐）**：`name+0` → 75/0；
  `WHERE name=75` → id=1；`name>70` → id=1；`name=75.0` → 1（DOUBLE 全比较）；
  `name<>"75"`/`name="abc"` → 2（字典序）；`d="2020-01-01"` 日期列 → 1；
  UPDATE SET 赋值区透传（WHERE 区仍改写）。
- **配套修正三件**：
  1. 字面量规则窄门：非串标识符 op 串字面量的比较不再包字面量侧
     （`WHERE name='abc'` 是列值语义门，非数值化面）——修正 BATCH-142
     主批把 `x='str'` 误包致 DF 拒收的潜在病灶；
  2. `operand_left/operand_right` 限定名/小数吞点：`t.col` 此前被拆成
     `t` 与 `col` 两个操作数、`10.5 DIV 2` 左操作数误取 `5`——补点续吞
     （DIV/比较链/列隐转三规则共享此修正）；
  3. 双引号串窄门：`name="abc"` 首版漏判 `"` 形态 → 列侧误包 → DF
     "coalesce should have been simplified to case" 内部错误（stash 对照
     实锤基线正常、本批引入，当即修复：串字面量判定含 `'` 与 `"` 双形态）。
- **单测**：dialect 组 13/13（新增列隐转 5 测：算术/比较、窄门、SET 透传、
  限定名、多字节回归）；mywire lib 65/65 全绿（含此前移交的
  stmt_prepare_execute_select，本次实测已过——同事域已修，如实记录）。
- 边界：列对列（Utf8 vs Utf8）不动（DF 同型比较本通）；UPDATE SET 双引号
  形态报 non-constant 是 DSQP 域已知限制（单引号通），非本批。
