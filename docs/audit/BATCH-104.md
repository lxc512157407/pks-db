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

**时间线（护栏价值实证）**：差分 sweep 600/600 全绿在 01:14（plan65 S1a
之前）；01:50 同事提交 timestamptz 批次 + 02:27 仍在改 temporal 改写 →
当前 date 行为漂移。**差分语料是同事批次落地后的第一道回归网**：落地后立即
重跑 `slt_pks_native_diff`，mismatch 逐条归因（WIP 回归 → 同事修；既有缺陷
→ 本条目范围）。

**语料处置（维持）**：date 族在修复前禁用等值类谓词（eq / IN / NOT IN /
OR-of-eq / 退化 BETWEEN）；**范围类谓词当前也不可信（WIP 期全表返回），
待 temporal 批次落地复测后决定恢复或同样裁剪**。范围实测正常的结论已过时
（那是 01:14 前的代码），本条目 §五的待修方向相应挂起。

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

## 四、float4 科学计数渲染错位（🟠 显示错值）

**现象**（`SELECT f1 FROM FLOAT4_TBL` 全表扫描，DF 路径行渲染）：
- 行值 `1.2345678901234e+20` → 渲染 `12345678901234.0e+20`
  （按十进制解读 = 1.2345678901234e+33，量级错 10^13）；
- 行值 `1.2345678901234e-20` → 渲染 `12345678901234.0e-20`（=1.23e-7）。
- 普通值正常：`-34.84` / `1004.3` / `0.0`。

**结论**：疑似 f32 有效位（尾数）与十进制指数拼接错误（float4→f64 展示链）。
注意：该缺陷**双通道同时存在**（渲染层共用），差分对拍抓不到，属单路径回归
面——本条目登记以补差分盲区。

**语料处置**：不涉行域（这些值不出现在生成器断言的谓词结果中）。
`retire_when`：渲染修复后可作为差分/单路径语料锚点。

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

1. 【挂起-撞车面】date 过滤等值 0 行 + 范围全表返回——date 过滤链正被
   plan65 S1a 线重构（`rewrite_temporal_special` / arrow_conv / schema），
   等其落地后重跑 `slt_pks_native_diff` 归因：WIP 回归归同事线，存量缺陷
   按本条目机理修（DSQP 侧 `parse_numeric_op` 对 ISO 日期串的降级路径 +
   DF 侧谓词值与 VarStr 存储的对齐）。
2. 【挂起-同上】无效日期/溢出输入的拒绝或饱和语义（PG 口径对齐；涉及
   INSERT 值校验）。
3. 【可并行】float4 科学计数展示（f32→f64 转换尾数/指数拼接，§四——
   双通道同错的渲染层，不与 temporal 线冲突）。
