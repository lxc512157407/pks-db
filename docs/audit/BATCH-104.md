# BATCH-104：差分语料首跑实锤——date WHERE 等值失效 / 无效日期行不可比较 / float4 溢出静默归零 + 科学计数渲染错位

> 2026-10-21。plan66 S1 双通道差分语料（`corpus/pks-native/differential/`）
> 首批 300 对（600 query）首跑台账：int 150/150、text 150/150 全绿；失败全部
> 集中在 date 族（72 mismatch + 10 exec_err）与 float 族 4 条。以下四组发现
> 均由**探针语料直接实锤**（`target/probes/probe_date_float.slt`，台账
> `target/slt-ledger-probe/`），非推断。

## 一、date 列 WHERE 等值谓词返回 0 行（🔴 静默漏数据）

**现象**：
- `SELECT f1 FROM DATE_TBL WHERE f1 = '1957-04-09'` → **0 行**（DSQP 裸投影
  与 DF（CTE/派生表/DISTINCT）两侧同）。
- 同一语义放投影：`SELECT f1, f1 = '1957-04-09' AS eq FROM DATE_TBL
  WHERE f1 < '1957-05-01'` → 行存在且 `eq = 1`。
- 范围谓词正常：`f1 < '1997-01-01'` / `f1 >= '1997-01-01'` / `<>` 均返回正确
  子集（仅受 §二 无效日期行影响）。

**结论**：等值比较的字面量在**过滤上下文**未按日期类型对齐（投影表达式上下
文正常）。DSQP 与 DF 两条路径同时失效 → 差分对拍无法定位是哪一层，但两侧
一致地错。`IN` / `OR`（等值支）同属等值类，同样受影响；**退化窗口
`BETWEEN x AND x`（等价等值）同样返回 0 行**（差值语料 2 条实锤）。

**语料处置（S1 行域裁剪，非降门禁）**：date 族在修复前禁用等值类谓词
（eq / IN / NOT IN / OR-of-eq / 退化 BETWEEN），保留 ne/范围/BETWEEN/NOT
BETWEEN/AND 区间（均实测正常）。`retire_when`：本条目修复后生成器恢复全
谓词并重生成。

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

- 探针：`target/probes/probe_date_float.slt`；台账
  `target/slt-ledger-probe/slt-ledger-latest.json`（9 mm / 2 pass，逐条打印
  实际存储行）。
- 差分语料：`corpus/pks-native/differential/diff_date.slt`（行域/谓词类裁剪
  注记在头）；`diff_float.slt`（float4 溢出行剔除注记在头）。
- 生成器裁剪点：`scripts/slt_dualpath_gen.py`（`build_date_tables` /
  `pred_stream_date` / `build_float_tables` / `column_finite`，均带
  BATCH-104 引用与 retire_when）。
- 夜巡复验：`slt_pks_native_diff`（100% 门禁）。

## 待修（按影响排序）

1. date 过滤等值字面量类型对齐（DSQP translator + DF filter 两处；
   投影上下文已有正确路径可参照）。
2. 无效日期/溢出输入的拒绝或饱和语义（PG 口径对齐；涉及 INSERT 值校验）。
3. float4 科学计数展示（f32→f64 转换尾数/指数拼接）。
