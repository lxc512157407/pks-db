# BATCH-94：runner rowsort 双侧同规排序——PG pinned 数值序 vs actual 字典序口径根修

> 2026-10-20 晚。BATCH-93 §八 发现（probe3/probe4 实证），§九 勘误后以
> B94 台账为对拍依据完成验证。净收益 **+101 pass（1,417→1,518，16.91%）**、
> 16 文件 UP、**0 文件 DOWN**（纯收益零误伤）。

## 一、根因

sqllogictest crate（0.29.1）的 `apply_record` 只对 **actual** 排序
（RowSort=行向量字典序 `rows.sort_unstable()`；ValueSort=展平值排序），
pinned 侧按语料原样参与比较。PG regress 转换语料的 pinned 块是 **PG
渲染序（数值序）**——负数（`-2 < -1` 但字典序 `"-1" < "-2"`）与
多位数（`9 < 10` 但字典序 `"10" < "9"`）系统性错位 → 无条件 mismatch。

**实证链**（BATCH-93 §八）：probe3（pinned 数值序 `-2..2`）mismatch /
probe4（pinned 字典序 `-1,-2,0,1,2`）零 mismatch——锁死排序口径差异。

## 二、修法

`tests/slt_corpus_runner.rs::rows_match` 增加 `sort_mode` 参数
（调用点从 `QueryExpect::Results { sort_mode, .. }` 解构传入）：

- **RowSort**：actual 侧 `sort_unstable_by_key(norm_line(join(" ")))` 与
  pinned 侧 `sort_unstable_by_key(norm_line)` 用**同一比较器**（norm_line
  归一：浮点 .0 尾/零符号/token 折叠）预排后走原 rows_match_sorted。
- **ValueSort**：两侧展平成归一值序列（pinned 按空白拆值）各自排序后
  整体比。
- **NoSort/None 不动**（顺序敏感语义保持）；**hash 记录不动**（hash 已按
  排序后内容计算，重排会破坏 hash 对拍——rows_match 前置 is_hash 守卫）。

双侧同规 = 无论语料侧写的是数值序还是字典序，只要**值集合相同**即通过
（这正是 rowsort 的本意：消除行序敏感性）。

## 三、验证

- **probe 双验证**：probe3（数值序 pinned）由 mismatch 转**零 mismatch**；
  probe4（字典序 pinned）保持零 mismatch。
- **三段全量对拍**（B94 台账，与 v17 同代码水位、同段清单，唯一差 =
  本修复）：
  - v17：8,975 q / 1,417 pass（15.79%）/ mm 2,323
  - **B94：8,975 q / 1,518 pass（16.91%）/ mm 2,222**
  - 净 **+101 pass、mm -101、exec_err 持平**；16 文件 UP、0 文件 DOWN
    （Top：jsonb_jsonpath +23 / incremental_sort +17 / collate +15 /
    float8 +12 / window +11 / select_implicit +6）。
- 跑法口径：`SLT_BOOL_STYLE=tf SLT_SKIP_FILES=collate.windows.win1252.slt
  SLT_SHARED_CATALOG=1` + 三段（见 BATCH-93 §八）。**2026-10-20 晚
  BATCH-96 已根修该文件挂死（temporal 改写器 char-boundary panic），
  后续跑批可移除 `SLT_SKIP_FILES`（该文件 62~67 query 恢复入分母）。**

## 四、基线勘误联动（重要）

本批验证过程中发现 v17 不能作对拍基线（BATCH-93 §九 勘误）：v16
（828164c15，1,546/17.81%）才是提交态定基；v17 的 -77 是当轮毒化连锁
噪声。**后续任何跑批对拍以 v16（提交态）或 B94（工作区+本修复）为准**；
pg_input_* 等指纹优先级需从干净基线重读。

## 五、改动

- tests/slt_corpus_runner.rs：rows_match 签名 +sort_mode；Row/ValueSort
  双侧同排分支；调用点解构传参。纯 harness 层，零引擎改动。

## 复验命令

```bash
# 单 probe 验证
SLT_BOOL_STYLE=tf SLT_CORPUS_DIR=target/slt-probe-b93 SLT_FILES=probe3.slt \
SLT_LEDGER_DIR=target/slt-ledger-probe3-v2 \
cargo test --test slt_corpus_runner --features sql-full -- --test-threads=1
# 三段全量（B94 口径）
# 见 BATCH-93 §八 命令模板 + SLT_SKIP_FILES=collate.windows.win1252.slt
```
