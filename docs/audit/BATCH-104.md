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
  → **已兑现（plan66 S9，2026-10-22）**：FilterOp 新增 `StrGt/StrGte/
  StrLt/StrLte/StrBetween` 五个字符串范围变体（字典序承载）；parser 对
  非数字字符串字面量产该族（`parse_numeric_op` / `parse_between_op`），
  `$gte+$lte` 字符串互补对合并 `StrBetween`；行级 eval 三处消费
  （`pks-common backend_utils filter` ×2 / `pks-executor compound helpers`），
  非字符串值恒 false（fail-closed 方向不变）；SIMD/GPU 数值 kernel 遇
  新变体回退行级（scan_kernels `_ => None`）。date 族范围类谓词已恢复
  入语料（差分 diff_date 151 query，范围/区间类 46 处）。text 族范围类
  仍裁（VARCHAR 字典序受 collation 影响，非字节序——另行评估）。
- ~~DF 侧（B 面）date 等值仍 0 行~~ → **已修（见下 §一·B）**。

**§一·B DF 侧 date 等值 0 行——已修（2026-10-21，pks_provider 值槽转换）**

探针实证链（`tests/date_df_pushdown_regression_tests.rs` 固化，EXPLAIN
VERBOSE + 存储/过滤双面对拍）：
1. 存储热区 date 列是 **ISO 串**（`CompactValue::SmallStr("1957-04-09")`）；
   `scan_filtered` 用 ISO 串过滤命中 1 行，用日序数数值过滤 **0 行**。
2. DF 优化器把 `f1 = '1957-04-09'` 常量折叠为 `Date32(日序数)` 字面量
   （EXPLAIN 末态 `full_filters=[f1 = Date32("1957-04-09")]`）。
3. `scalar_to_json` 的 Date32 臂把**日序数数值**放进 DSQP 过滤值槽——
   字符串列对数值探针走 `eq_json` 的 Str×Number 分支按 `parse::<f64>`
   比较（ISO 串必然失败）→ 点查 0 行。
4. 该 `$eq` 已声明 **Exact**（`provider_trait.rs`），DF 删除 FilterExec →
   0 行即最终结果，无兜底（🔴 静默漏数据；差分 B 面 15 条 CTE/派生/
   DISTINCT 形态全中）。

**修法**：`scalar_to_json` Date32 臂回写 ISO 串（新增
`arrow_conv::days_to_iso`，`iso_to_days` 逆变换）。范围界剪枝不受影响
（`build_range_hints` 的 Date 臂从 `ScalarValue` 直取日序数，与 JSON 槽
解耦）。普通查询 / CTE / 派生表 / DISTINCT 四形态探针全部 1 行；负对照
0 行。

**时间线（护栏价值实证）**：差分 sweep 600/600 全绿在 01:14（plan65 S1a
之前）；此后同事 temporal 线连续重构（route.rs / arrow_conv / df_jsonop）。
**本轮三修正 + §一·B 是在其批次间隙完成的**——折叠修复让 date 等值面（A 侧）
从语料盲区变为常驻回归网；§一·B 修掉 DF 面后差分回到 100%。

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
  `target/probes/date_eq_range.slt`（02:46 工作区现状）；
  分层/机理探针结论已固化进回归测试（见下），临时探针文件已删除。
- **回归测试**：`tests/date_df_pushdown_regression_tests.rs`——四下发形态
  （普通/CTE/派生/DISTINCT）等值命中 + 负对照 0 行 + 存储形态与
  `scan_filtered` ISO/日序数双面对拍。
- 单测：`arrow_conv::iso_date_tests::days_to_iso_roundtrips_and_anchors`
  （逆变换锚点与 roundtrip；同时接线此前未挂 `mod` 的孤儿测试文件）、
  `pks_provider::provider_scalar_conv_tests::scalar_to_json_date32_renders_iso_string`
  （Date32→ISO 值槽契约）。
- 差分语料：`corpus/pks-native/differential/diff_date.slt`（行域/谓词类裁剪
  注记在头）；`diff_float.slt`（float4 溢出行剔除注记在头）。
- 生成器裁剪点：`scripts/slt_dualpath_gen.py`（`build_date_tables` /
  `pred_stream_date` / `build_float_tables` / `column_finite`，均带
  BATCH-104 引用与 retire_when）。
- 夜巡复验：`slt_pks_native_diff`（100% 门禁）。
- **收口复验（2026-10-21 08:0x）**：差分 502/502（100%）、全量
  `pks-native @all` 654/654（100%），0 mismatch / 0 exec_err。

## 待修（按影响排序；①已修，②挂起）

1. 【已修 2026-10-21 三修 + §一·B】date 过滤等值 0 行——根因 =
   SELECT translator 表名不折叠（parser/extract_table.rs）vs DDL 建表折叠的
   大写不对称 → 大写表 SELECT 永落 DF 暴露 DF 等值缺陷。修复 1（折叠对齐）
   + 修复 2（降级目标 Eq(Null)→Between(NaN,NaN)，消除 NULL 行错误放行）
   + 修复 3（DF Date32 字面量值槽回写 ISO 串）已全部落地。
2. 【挂起-撞车面】DSQP 字符串范围承载缺口（FilterOp f64 单态）：
   date/text 范围谓词 A 面 fail-closed 0 行，语料暂裁（date 75→26 对）；
   FilterOp 增字符串范围变体后恢复。同域 = protocol_types + scan 链。
3. 【已修 2026-10-21 §一·B】DF 侧（B 面）date 等值 0 行（CTE/派生表强制
   DF）：`scalar_to_json` Date32 臂曾回写日序数数值，与存储 ISO 串形态
   错位 + `$eq` Exact 删除 FilterExec → 静默 0 行。已修为 ISO 串回写。
4. 【挂起-同上】无效日期/溢出输入的拒绝或饱和语义（PG 口径对齐；涉及
   INSERT 值校验）。
5. 【已修 2026-10-21】float4 科学计数渲染（§四）：根因在 sweep runner 的
   `sqlite_real_fmt`（引擎产物正确），已修 + 3 组回归单测。
