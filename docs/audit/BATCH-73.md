# BATCH-73 登记册（B67：upsert 算术自赋值收编 + feature 转发落地，2026-10-16）

- 编号说明：语料批次内部代号 B67，`docs/audit/` 顺延 **BATCH-73**。
- 基线：v20 主线台账（同集 85.92%）；BATCH-72 挂账两条。
- 改动面：`Cargo.toml`（转发一行）+ `crates/pks-sql-compat/src/translator/translate_dml.rs`（resolve_upsert_assignments 两臂）+ `scripts/mysql_dialect_normalizer.py`（v1.15 恢复）+ 语料重生成。

## 一、根因链完整闭环（B66 取证批的续章）

BATCH-72 定案的 feature 转发落地后（`pks-datafusion/sql-compat`），upsert 仍报
"Insert-on clause not supported"——第二层根因：**upsert SET 非常量表达式**被
`resolve_upsert_assignments` 显式 Err（"only literal values or excluded.<col>"），
`route()` 的 `if let Ok` 静默落 DF 兜底。语料普查：`col ± N` 算术自赋值 62 处
（主宗 `c=c+100`）、`values(col)` 引用 16 处、其它表达式 23 处。

## 二、修复（三层联动，全部复用既有语义面）

1. **转发落地**：`sql-compat = [..., "pks-datafusion/sql-compat"]`——router DSQP 直译块进 runner 二进制（BATCH-72 挂账②一行收编）。
2. **算术自赋值**：`resolve_upsert_assignments` 补 `arith_self_assignment` 复用（UPDATE 侧 F-01 同款——`col op <常量>` → 引擎原子算子 read-modify-write）。
3. **values(col) 引用**：新增 `resolve_values_ref`（`VALUES(col)` = excluded 对位，仅字面量行值）。
4. **v1.15 恢复**：语句头 INSERT 补 INTO（受益前提=直译路径可达，已满足）。

## 三、验证

- 真探针 p5（statement **ok** 期望的 upsert，BATCH-72 假绿教训的修正验证法）：**4/4**。
- `cargo check --lib` 零错；全量构建 30m13s（途中 E0428 六处重名为同事 stash 叠加瞬时态，其自愈后消失——非本批引入）。
- **v21 分段全量**：32 段收账 937 文件（B66 起的长跑态挂死族扩大——`insert..select..union` 型 `stmt_timeout_hard` 60s 硬杀熔断三主宗文件收不了账），**同集 937 文件 ok 数与 v20 逐文件完全一致 = 零回归**。upsert 修复收益由 p5 探针承载（主宗文件恢复可收账后并入后续代际）。

## 四、挂账（engine 侧，三件）

1. `insert..select..union` 长跑挂死（`insert_update.slt` L700 形态，60s 硬杀必熔断——upsert 主宗文件收账阻塞点）。
2. BATCH-72 挂账① DSQP SELECT 直译空批量：B67 诊断构建三重不复现（v5×3/min/insert.slt 全 clean），判定为 BATCH-72 时段临时构建态，非稳定缺陷——观察项。
3. 其余 upsert 表达式形态（concat/last_insert_id/if 等 23 处）保持显式 Err 落 DF（DF 原生可算，语义无损）。

## 五、过程事故

TOML 数组注释内闭合括号两次踩坑（`]` 落在 `#` 行内=未闭合）——**Cargo.toml feature 数组的多行注释编辑后必须跑 `cargo check -p <根包>` 验语法**。
