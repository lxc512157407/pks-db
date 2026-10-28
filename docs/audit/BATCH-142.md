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

1. ~~**`10/4=2.5000` vs `2`**~~ **已收口（2026-10-27 前端文本层，"无需类型
   系统立项"）**：对拍实测 DF 的 DECIMAL 除法输出 scale 规则与 MySQL
   div_scale_increment=4 **同构**（左操作数 scale + 4）——新规则
   `rewrite_mysql_decimal_div`（dialect_rewrite.rs，挂 DIV 之后/串隐转
   之前）：`/` 两侧操作数各包 `CAST(x AS DECIMAL(38, scale))`（scale 从
   字面量小数位推导，列按 0 诚实边界）；右侧参与是 `10/4.0000=2.5000`、
   `7/3.5=2.0000` 对拍锚。**连带**：truncate UDF 补 Decimal128 入参臂
   （MySQL TRUNCATE 本就接受 DECIMAL——DIV 产物 TRUNCATE(CAST..,0) 依赖
   此）。值面 9 项全家福（10/4、100/3、1/8、10.5/2、10/4.0000、7/3.5、
   10 DIV 3、-7/2、混合四则）与 MySQL 逐值对齐；harness "SELECT 算术"
   场景转绿（33/1）。列操作数带真实 scale 的 DECIMAL 列对齐留给
   catalog 精度通道（BIT 桥同款，另批）。
2. **字符串函数场景 `12/6`**：BATCH-141 引擎 bug（upper/concat × 长度
   函数同句多字节串膨胀）投影——**已破案收口（BATCH-141 破案记，
   commit 0f5a51c90）**。
3. **stmt_prepare_execute_select**：score 值空串 vs 75.0，stash 对照实锤
   预存（同事域；占位符插值路径列值编码）。
4. ~~（2026-10-27 增记）sql-compat `range_constructors::tests::
   null_bound_yields_null` 红~~（同事 plan71 后续提交已同步）。
5. **~~sql_mode 承诺面（UPDATE WHERE 隐转）~~ 已收口（2026-10-28 §三②
   终刀，"harness 34/0 全绿"）**：原定性"需 sql_mode 会话面支持另批"
   被实测推翻——MySQL 严格模式是**读写不对称**单点语义：SELECT 容忍
   截断（pks 已对齐），UPDATE/DELETE 的 WHERE 串列数值比较遇非数值文本
   报 ERROR 1292 且整句不落库。三件套落地：
   - `strict_double` UDF（pks-sql-compat/math_functions/strict_double.rs，
     3 单测）：非数值文本 → DF 求值期抛 `1292 Truncated incorrect
     DOUBLE: '<v>'`（inf/nan 文本同拒）；NULL 透传；
   - 改写层读写分叉（dialect_rewrite）：UPDATE/DELETE WHERE 串列比较包
     `strict_double(col)`，SELECT 保持 `COALESCE(TRY_CAST(..),0)` 宽松
     ——三形态单测锚；
   - DML 入口预检（exec.rs `strict_mode_precheck`）：WHERE 含 strict_
     double 标记即发 DF 探询；**DF 惰性求值坑（trace 实锚）：UDF 错误在
     collect 期抛，sql_dataframe 只建 plan 返 Ok——错误面必须以 collect
     结果为准**，否则静默放行；MyErr.from_exec 消息指纹升 1292/22007，
     value 提取剥引（文案逐字对齐 MySQL，harness 逐字比对过门）。
   探询**不带 LIMIT**（DF 流式早停会让 UDF 漏评估后续行——行序依赖
   实测同语句两次一错一静默）。终账：mysql harness **34/0 首次全绿**；
   e2e 四形态验证（UPDATE 1292 拒/回读不变/SELECT 宽容/全数值数据正常）。
6. **SKIP_MISSING（SELECT CAST 的 SIGNED 铸型）已收口（2026-10-28 第二刀，
   harness 35/0）**：`CAST(x AS SIGNED/UNSIGNED [INTEGER])` 是 MySQL 专有
   铸型目标——sqlparser 收为 Custom 类型，DF convert 落 "Unsupported SQL
   type SIGNED"（REGCLASS 同族；但 SIGNED 不能剥 cast）。新规则
   `rewrite_cast_signed_to_bigint`（span 收集+从后往前整段替换）：
   ①铸型目标换 DF 原生 BIGINT；②取整口径——MySQL 四舍五入（3.7→4/
   -3.7→-4，DF CAST→Int64 是截断），内层包 ROUND(x,0)，串字面量再包
   TRY_CAST(.. AS DOUBLE)（DF ROUND 不收 Utf8，Internal error 实锚）；
   ③序号别名 `__sgn<N>` 消 DF 同名投影（"Projections require unique
   expression names"——多 CAST 同内核句；--skip-column-names 不比列名，
   值面不受影响）。**实现三坑**（字节位实锚）：CAST 是 4 字母（旧版误比
   5 字节切片恒假）；`CAST (`（空格形态）paren-4 差 1 需跳空白回词首；
   多替换用原句位切 out 缓冲会错乱——span 法从后往前替换。值面八形态
   （含负数/UNSIGNED/SIGNED INTEGER/CAST 空格形/非 SIGNED 的 AS 不动）
   双端逐字对齐；mywire 68/68。
   **mysql harness 终态 35/0 · SKIP_MISSING=0**（仅余 3 个 META 身份面
   SKIP_NOT_COMP——形态同构设计，非差异）。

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
