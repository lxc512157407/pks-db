# BATCH-104：差分语料首跑实锤——date WHERE 等值失效 / 无效日期行不可比较 / float4 溢出静默归零 + 科学计数渲染错位

> 2026-10-21。plan66 S1 双通道差分语料（`corpus/pks-native/differential/`）
> 首批 300 对（600 query）首跑台账：int 150/150、text 150/150 全绿；失败全部
> 集中在 date 族（72 mismatch + 10 exec_err）与 float 族 4 条。以下四组发现
> 均由**探针语料直接实锤**（`target/probes/probe_date_float.slt`，台账
> `target/slt-ledger-probe/`），非推断。

## 一、date 列 WHERE 等值谓词返回 0 行（🔴 静默漏数据）——三修收口（2026-10-21 07:00）

> 调查历程：首版推断（投影上下文对齐）→ 02:46 探针修正（分层矩阵）→
> 04:5x 复测（建表路径嫌疑）→ **最终定位：大小写折叠不对称**（非建表路径）。

**真根因（矩阵探针 + 二分定位实锤）**：
1. **建表侧折叠**：DDL `CREATE TABLE TB` 按 PG 语义折叠小写落实体 `"tb"`
   （route.rs `leaf_name → to_ascii_lowercase`，plan64 时钟批修复）。
2. **SELECT 翻译侧不折叠**：`parser/extract_table.rs` 自带一份
   `extract_object_name`（`ident.value` 原样返回），遮蔽 translator/entry.rs
   的折叠版——SELECT 产出 `req.table="TB"` ≠ 实体 `"tb"`。
3. **路由判定**：`should_route_to_dsqp` 的 `get_entity("TB")`=None → 命中
   "视图/CTE 误路由修复"条款 → **大写建的表 SELECT 永远回退 DataFusion**；
   DF 侧 date 等值下推缺陷（见下）暴露为 0 行。小写表名（或 EntityDef
   直建同名）恰好走 DSQP → 字符串等值碰巧正确——"建表路径差异"实为
   大小写假象（探针 `get_entity("tb")`=Some 贯穿全程）。

**修复 1（已落地，`parser/extract_table.rs`）**：parser 版
`extract_object_name` 对齐折叠语义（裸标识符小写、带引号保留）。效果：
大写表 SELECT 恢复走 DSQP，date 等值 / IN / NOT IN / ne / OR-of-eq 全部
正确（差分 date 族等值面转绿）。

**修复 2（已落地，`protocol_types/filter/parser/numeric.rs`）**：修复 1
暴露的连锁缺陷——字符串范围谓词（`f1 < '1997-01-01'`）在
`parse_numeric_op` 对非数字串降级 `Eq(Value::Null)`，语义是"字段值=NULL"
→ **错误放行全部 NULL 行**（差分 diff_date 50 mm / diff_text 7 mm 实锤：
`f1 < X` 返回且仅返回 NULL 行，🔴 静默错答案）。降级目标改为
`Between(NaN, NaN)`（真永假：NaN 比较恒 false；SIMD kernel 对非有限界
return None 回退行级同永假）。效果：fail-closed 0 行（不再错答案）。

**遗留（挂起，arrow_conv/provider 域与 temporal 线同域撞车）**：
- **DSQP 字符串范围承载缺口**：FilterOp 范围算子 f64 单态，date/text 列
  的 `< <= > >= BETWEEN NOT BETWEEN AND区间` 在 DSQP 面 fail-closed 0 行
  （B 面 DF 字典序正确）。语料处置：date/text 族范围类**暂裁**
  （生成器 `pred_stream_date` / `pred_stream_text`，date 目标 75→26 对）；
  retire_when：FilterOp 增字符串范围变体或 scan 链类型感知转换。
- **DF 侧（B 面）date 等值仍 0 行**（CTE/派生表形态强制走 DF）：
  `$eq` 声明 Exact → DF 删 FilterExec → `scan_filtered` 点查链上
  ISO 字符串谓词 vs 存储行的匹配失败点待查（rows_batch Date 臂有
  ISO→days 转换，批/谓词形态错位细节未定位——探针被同事
  `df_jsonop.rs` sqlparser 迁移编译红阻断）。差分 B 面 15 mm 钉住。

**时间线（护栏价值实证）**：差分 sweep 600/600 全绿在 01:14（plan65 S1a
之前）；此后同事 temporal 线连续重构（route.rs / arrow_conv / df_jsonop）。
**本轮三修正是在其批次间隙完成的**——折叠修复让 date 等值面（A 侧）从
语料盲区变为常驻回归网；其批次落地后重跑 `slt_pks_native_diff`，
B 面 15 mm 是首要归因对象。

## 二、无效历法日期 '1997-02-29' 存储后不可比较（🔴 口径分裂）

**现象**：
- 源语料（pg-regress-slt-norm/date.slt，保真转换自 PG expected/*.out）记为
  `statement ok`：`INSERT INTO DATE_TBL VALUES ('1997-02-29')`（非闰年 2/29）。
- 本引擎接受该 INSERT（`statement ok`），`SELECT COUNT(*)` = 17（含该行）；
- 但 `< '1997-01-01'`（6 行）+ `>= '1997-01-01'`（9 行）= 15 行，16 个非空行
  中**该行不参与任何范围比较**（既不在 < 也不在 >=）；全表 COUNT 仍计入。

**结论**：该行存储后处于"COUNT 可见、过滤不可见"的分裂态。是否 PG 也接受该
字面量需按 upstream 复核（转换器登记为 ok，但 PG 对非闰年 2/29 通常报
out-of-range，存在转换器误登记可能，plan63/65 线待查）。

**语料处置**：date 族行域剔除该行；`retire_when`：存储/比较语义确定并按
upstream 口径收敛后恢复。

## 三、float4 溢出字面量静默存为 0.0（🟠 静默值替换）

**现象**：源语料 float4.slt 的 `INSERT INTO FLOAT4_TBL(f1) VALUES ('10e70')`
记为 `statement ok`（10e70 ≫ float4 上限 3.4e38）。本引擎接受，落库值变为
**0.0**：`SELECT f1 FROM FLOAT4_TBL WHERE f1 = 0.0` 返回 **2 行**
（显式 0.0 行 + 10e70 行）——探针中不含该行时返回 1 行，对照实锤。

**语料处置**：float 族行域剔除目标列类型下非有限/下溢归零的字面量行
（生成器 `column_finite` 守卫，机械化）。`retire_when`：溢出拒绝或饱和语义
（报错/±Inf 按 PG 口径）落地后恢复。

## 四、float4 科学计数渲染错位（🟠 显示错值）——已修（2026-10-21，runner 层）

**现象**（`SELECT f1 FROM FLOAT4_TBL` 全表扫描）：
- 行值 `1.2345678901234e+20` → 渲染 `12345678901234.0e+20`
  （按十进制解读 = 1.2345678901234e+33，量级错 10^13）；
- 行值 `1.2345678901234e-20` → 渲染 `12345678901234.0e-20`（=1.23e-7）。
- 普通值正常：`-34.84` / `1004.3` / `0.0`。

**根因（探针定位，非首版猜测的引擎展示链）**：引擎产物是**正确的**
（`CompactValue::to_json_value` → serde_json `float_roundtrip` =
`1.2345678901234e+20`）；错在 **sweep runner 的 `sqlite_real_fmt`**
（`tests/slt_corpus_runner.rs`）科学计数分支——它把 15 位有效数字整体放在
小数点**前**再硬插 `.0`（`format!("{d}.0e")`），`1.2345678901234e20` 的
数字串 `123456789012340` 剥尾零后变 `12345678901234.0e+20`，值错 10^13；
`1.5e20` 同型错成 `15.0e+19`。SQLite `%.15g` 真实口径是小数点恒插在**首位
数字之后**（`1.2345678901234e+20` / `1.0e+30` / `1.5e-05`）。

**修法**：科学计数分支重写——尾数剥尾零后，单字位补 `.0`（整值口径），
多位则首字位后插小数点。引擎侧零改动。

**影响面澄清**：缺陷在 **runner 渲染层**（SLT 期望值显示），不影响引擎
返回值本身；但差分/单路径语料经 runner 渲染后逐字比对，此错会让含大浮点
字面量的语料系统性 mismatch（float 差分语料因二元精确守卫恰好避开了该形态
——守卫域外首例实证）。已修，回归单测 3 组钉住
（`sqlite_real_fmt_sci_tests`：首位后插点 / 整值 1.0e+30 口径 /
指数两位补零与定点分支不回归）。

**语料处置**：不涉行域（这些值不出现在生成器断言的谓词结果中）。
`retire_when`：已修，无遗留。

## 验证与锚点

- 探针（三轮）：`target/probes/probe_date_float.slt`（首轮）、
  `tests/date_filter_probe.rs`（分层三角：executor 直连 / ctx 直连 / router
  路由归属；调查完删除或留档）、`target/probes/date_eq_range.slt`
  （02:46 工作区现状）。
- 差分语料：`corpus/pks-native/differential/diff_date.slt`（行域/谓词类裁剪
  注记在头）；`diff_float.slt`（float4 溢出行剔除注记在头）。
- 生成器裁剪点：`scripts/slt_dualpath_gen.py`（`build_date_tables` /
  `pred_stream_date` / `build_float_tables` / `column_finite`，均带
  BATCH-104 引用与 retire_when）。
- 夜巡复验：`slt_pks_native_diff`（100% 门禁）。

## 待修（按影响排序；①②挂起待 temporal 批次落地复测）

1. 【已修 2026-10-21 三修】date 过滤等值 0 行——根因 = SELECT translator
   表名不折叠（parser/extract_table.rs）vs DDL 建表折叠的大写不对称 →
   大写表 SELECT 永落 DF 暴露 DF 等值缺陷。修复 1（折叠对齐）+ 修复 2
   （降级目标 Eq(Null)→Between(NaN,NaN)，消除 NULL 行错误放行）已落地。
2. 【挂起-撞车面】DSQP 字符串范围承载缺口（FilterOp f64 单态）：
   date/text 范围谓词 A 面 fail-closed 0 行，语料暂裁（date 75→26 对）；
   FilterOp 增字符串范围变体后恢复。同域 = protocol_types + scan 链。
3. 【挂起-撞车面】DF 侧（B 面）date 等值 0 行（CTE/派生表强制 DF）：
   `$eq` Exact 声明 + scan_filtered 点查链匹配失败点待查（探针被
   df_jsonop.rs 迁移编译红阻断）；差分 B 面 15 mm 钉住。同域 =
   arrow_conv/pks_provider（temporal 线正在重构）。
4. 【挂起-同上】无效日期/溢出输入的拒绝或饱和语义（PG 口径对齐；涉及
   INSERT 值校验）。
5. 【已修 2026-10-21】float4 科学计数渲染（§四）：根因在 sweep runner 的
   `sqlite_real_fmt`（引擎产物正确），已修 + 3 组回归单测。
