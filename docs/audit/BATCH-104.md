# BATCH-104：差分语料首跑实锤——date WHERE 等值失效 / 无效日期行不可比较 / float4 溢出静默归零 + 科学计数渲染错位

> 2026-10-21。plan66 S1 双通道差分语料（`corpus/pks-native/differential/`）
> 首批 300 对（600 query）首跑台账：int 150/150、text 150/150 全绿；失败全部
> 集中在 date 族（72 mismatch + 10 exec_err）与 float 族 4 条。以下四组发现
> 均由**探针语料直接实锤**（`target/probes/probe_date_float.slt`，台账
> `target/slt-ledger-probe/`），非推断。

## 一、date 列 WHERE 等值谓词返回 0 行（🔴 静默漏数据）——机理修正（2026-10-21 02:46）

> ⚠️ 本节首版机理描述有误（"投影上下文正常/等值字面量未按日期类型对齐"是
> 推断）；下文为探针实证修正。**且当前工作区行为包含另一窗口进行中的
> temporal WIP（plan65 S1a，01:50 落地 + 02:27 仍在改
> `rewrite_temporal_special`），date 过滤面正在被其重构——本条目修复
> 必须等该批次落地后复测再定位，避免撞车。**

分层实证（`tests/date_filter_probe.rs` 三角验证 + SLT 探针）：

| 路径 | 等值 | 范围 |
|:--|:--|:--|
| 存储渲染 | 字符串 ISO（`f1: "1957-04-09"`，含 `_pks_seq`） | 同左 |
| DSQP 原生（executor 直连） | ✅ 1 行（字符串等值命中） | ❌ 0 行（`$lt:"1997-01-01"` 走 `parse_numeric_op` 的 `parse::<f64>` 失败 → 降级 `Eq(Null)` 永不匹配） |
| DataFusion（ctx 直连） | ❌ 0 行（provider schema 声明 Date32；`build_scan_predicates` Date 臂把 ISO 转 days 产 `PredValue::F64`，而存储 chunk 是 VarStr → `chunk_live_rows` 对 VarStr 列遇非 Str 谓词值**整 chunk 放行**交 FilterExec；FilterExec 按 Date32 求值本应正确——等值 0 行的准确原因待 temporal 批次落地后重查） | （WIP 期）全表不过滤 |
| router 实际路由 | → DATAFUSION（0 行） | → DATAFUSION |

**当前工作区行为（02:46 SLT 探针，与差分同通道）**：等值 0 行（静默漏数据）、
范围**全表返回不过滤**（静默多数据，更危险）、全表投影正常。

**04:5x 复测（新增，关键嫌疑转移）**：
- SLT 通道（`CREATE TABLE ... date` SQL DDL 建表 + router）：**仅 `=` 仍
  0 行**；`<>` / `IN` / `BETWEEN` / 范围**全部恢复正确**（02:46 的范围全表
  漂移已消失 → 确认那轮是 WIP 瞬态）。
- 同轮 Rust 探针（`EntityDef` 直建 `FieldType::Date` 表 + executor/router）：
  **等值/IN 正确（DSQP 1 行）、范围 0 行**（`$lt` 字符串走
  `parse_numeric_op` 的 `parse::<f64>` 失败 → 降级 `Eq(Null)`）。
- **两条建表路径行为相反** → 新嫌疑点：缺陷与**建表路径**相关（DDL 建表
  与 EntityDef 建表在 FieldType/存储表示/DF catalog 注册上不一致），而非
  单一查询层坏点。同事正在改的 `router/route.rs` 恰是建表/路由面——
  待其稳定后按"同一语义 × 两条建表路径"矩阵复测定位。
- 复测期间其分支多次编译红（`fn_tail.rs` / `Cast` 字段面），探针只能趁
  空隙跑（04:36 双门绿灯为窗口内结果）。

**时间线（护栏价值实证）**：差分 sweep 600/600 全绿在 01:14（plan65 S1a
之前）；01:50 同事提交 timestamptz 批次 + 02:27 仍在改 temporal 改写 →
当前 date 行为漂移。**差分语料是同事批次落地后的第一道回归网**：落地后立即
重跑 `slt_pks_native_diff`，mismatch 逐条归因（WIP 回归 → 同事修；既有缺陷
→ 本条目范围）。

**语料处置（维持）**：date 族在修复前禁用等值类谓词（eq / IN / NOT IN /
OR-of-eq / 退化 BETWEEN）。`IN` 在 04:5x 复测中已恢复正确、范围亦恢复，
但两条建表路径行为相反（见上）——**维持裁剪直到建表路径差异定位清楚**，
避免把瞬态语义固化进语料。本条目 §五的待修方向相应挂起并升级为
"建表路径一致性"排查。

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

1. 【挂起-撞车面】date 过滤等值 0 行——04:5x 复测显示**仅 SQL DDL 建表路径**
   的 `=` 仍坏（`<>`/`IN`/`BETWEEN`/范围已恢复）；EntityDef 直建表则等值好、
   范围坏（DSQP `parse_numeric_op` 对 ISO 串降级 `Eq(Null)`）。新方向：
   排查**建表路径差异**（FieldType/存储表示/DF catalog 注册三处对齐），
   而非单点查询层。等 temporal 批次（`router/route.rs` 施工中）落地后按
   "同一语义 × 两条建表路径"矩阵复测定位；WIP 回归归同事线。
2. 【挂起-同上】无效日期/溢出输入的拒绝或饱和语义（PG 口径对齐；涉及
   INSERT 值校验）。
3. 【已修 2026-10-21】float4 科学计数渲染（§四）：根因在 sweep runner 的
   `sqlite_real_fmt`（引擎产物正确），已修 + 3 组回归单测。
