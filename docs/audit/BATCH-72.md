# BATCH-72 登记册（B66：upsert feature 组合分歧取证与回退，2026-10-15）

- 编号说明：语料批次内部代号 B66，`docs/audit/` 顺延 **BATCH-72**。本批为**取证批**：修复定位到根因并验证，但**最终回退未落地**（引入新缺陷），全部证据链留册。
- 基线：v19 主线台账（同集 86.01%），Insert-on clause not supported 92 采样主宗（INSERT ... ON DUPLICATE KEY UPDATE，语料 186 处）。

## 一、根因（feature 组合行为分歧，三层取证）

1. **拒收差异**：同语句同身份（router.execute + super_admin）——集成测试（`--features sql-compat`）通过、runner（`--features sql-full`）报 Insert-on。
2. **转译器无辜**：`resolve_upsert_mode` 完整支持 `DuplicateKeyUpdate → Upsert(Update(map))`；`is_complex_statement` 对 INSERT 恒 false（必进转译尝试）。
3. **定案**：根包 `sql-compat` feature 的转发清单缺 `pks-datafusion/sql-compat`（只有 mcp）——sql-full 组合下 pks-datafusion 的 router DSQP 直译块被 feature 裁掉，DML 全落 DF 兜底，upsert 被 DF planner 拒。
4. **修复验证**：根 Cargo.toml 补转发 `"pks-datafusion/sql-compat"` 后重编（exe 19d3bbc93），p5 探针（statement ok 期望的 upsert）4/4 真绿。

## 二、回退原因（新 panic，证据链完整）

转发打开 SELECT 直译后引入 release-only panic：`select locate('@', email) from 空表` 越界（math_functions.rs:1420:33，len 0 index 0）。三重实锚：
- 旧 exe（bf5aa7e9）clean / 新 exe（19d3bbc9）PANIC 双跑对照；
- 最小复现四语句（drop/create t1 空/select locate）；
- dev 版同场景 rc=0（release-only，优化相关）。

**处置**：回退转发（Cargo.toml 注释留全套证据链与复启用条件——根修 DSQP SELECT 直译空批量缺陷后）。**挂账两条**：①DSQP SELECT 直译空批量越界（engine 侧）；②upsert feature 分歧修复（一行转发，待①落地）。

## 三、过程事故与教训

1. **假绿探针**：早期"探针通过"全是 `statement error` 期望块——真报错被记 ok。**upsert 类"期望成功"验证必须用 statement ok 块**。
2. **exe hash 弯路**：转发修复后编出新 exe（19d3bbc93）但继续跑旧 exe（bf5aa7e9）一轮才察觉——重编后必须核对 hash 变更。
3. **panic 行号映射失败**：cargo 对 mod 目录显示合并路径（math_functions.rs:1420），各子文件均 <1420 行，串接推算未收敛——**用行为消去法**（逐函数去留）而非行号反查定位。
4. **v1.15 INSERT 补 INTO 回退**：受益前提（upsert 直译路径）随转发回退而消失；v20 同集 -24 经三步归因（双 exe 对照→HEAD normalizer 输出比对→）定案为**同事引擎漂移**（非 v1.15、非语料、非 exe），但 v1.15 净贡献 ≈0 维持回退，helper 定义保留。

## 四、v20 全量（回退 exe + 回退语料）

1,308 文件同集 85.96%（v19 86.01%，-24 归同事引擎漂移，group_by -8/having -8 等 8 文件；BATCH-69 -8 同族）。挂死 skip 新增：foreign_key_binlog、global_status_gr、merge_innodb、subquery_all（4 文件，长跑态族）。

## 五、下一批候选

upsert 面挂账等 engine 侧①落地后一行收编（186 处）；其余同 BATCH-71 §四。
