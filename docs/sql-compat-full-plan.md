# PKS-DB SQL 兼容性「10 项全补齐」全量实施计划

> 文档目的：承接 SQL 兼容性审计结论（10 项缺口），在「功能级真补齐」目标下，给出逐项架构设计、依赖关系、关键改动点、工期与风险。
> 范围：HTTP `/sql`（PksSqlRouter，DSQP+DF 双路径）与 pgwire（`sql-compat` 插件）两个入口一致补齐。
> 状态：本文为**计划文档**，不含功能代码实现。
> **【2026-10-07 过时声明】**本文系 2026-09-29 规划快照，已被 `docs/plans/plan60-sql-standard-gap-remediation.md` 实质取代：#1 约束 / #2 RETURNING·UPDATE FROM / #3 二级索引（运行时面）/ #5 ALTER ADD·DROP CONSTRAINT / #6 MERGE·UPSERT / #8 SAVEPOINT / #10 CREATE VIEW 均已完成；#4 列类型变更挂账（G-02 诚实子集）、#7 GRANT/REVOKE 与 #9 存储过程仍部分。**勿将本文当现状缺口清单引用。**
> 基线事实（已勘察确认）：sqlparser 实际锁定 **0.62.0**；PAX 后端 `BackendImpl` 已有按 key 的 `update/update_atomic/update_with_txn`，**无 `merge_insert`**；事务层已有 `DsqpOperation::Begin/Commit/Rollback` + `txn_id` 缓冲模型；RBAC 核心 `pks-auth/src/rbac/registry.rs` 已暴露 `create_role/drop_role/grant_permission/revoke_permission`。

---

## 一、架构现状锚点（已确认）

| 子系统 | 现状 | 对补齐的意义 |
|--------|------|--------------|
| 解析层 | `sqlparser 0.62.0`；`DROP VIEW` 归并为 `Statement::Drop{object_type:View}`；`CreateView(CreateView)` 为结构体 | 接线时须按 0.62 AST 形态 |
| 路由层 | `PksSqlRouter::route/execute`，双路径；`apis.rs` 多语句已逐条 `route` | ALTER/约束/MERGE 的入口在此 |
| 引擎 ALTER | `alter.rs` 已有 `SetNotNull/DropNotNull/SetDefault/DropDefault`（改 `entity_graph` 元数据） | #5 剩余项在此扩展 |
| PAX 后端 | `BackendImpl` 支持按 key 点更新、事务缓冲删除；`columnar_store/block` 有块生命周期 API | #4 列重写走块重写+compaction |
| DF Provider | 自定义 `TableProvider` 支持 insert/update/delete，**无 `merge_insert`** | #6 MERGE 需补 provider 方法 |
| 事务层 | `DsqpOperation::Begin/Commit/Rollback` + `txn_id` + `buffer_delete` | #8 SAVEPOINT 在此加嵌套回滚 |
| RBAC | `pks-auth/src/rbac/registry.rs`：`grant_permission/revoke_permission/create_role/drop_role` | #7 GRANT/REVOKE 直连此层 |
| 可编程性 | 全仓无 trigger/sequence/procedure 痕迹 | #9 纯从零 |

---

## 二、依赖关系

```
#3 二级索引 ──┬──> #1 UNIQUE enforcement
              ├──> #5 ADD UNIQUE CONSTRAINT / ADD FOREIGN KEY
              └──> （索引维护基建）

#1 CHECK/FK enforcement ──> （写时扫描/引用校验，独立于 #3 但常共用 DML 钩子）

#4 PAX 列重写 ──> 独立重工程，解锁 ALTER DROP/CHANGE/MODIFY

#6 MERGE ──> 依赖 DF Provider 的 merge_insert 实现
#7 GRANT/REVOKE ──> 直连 pks-auth RBAC（无外部依赖）
#8 SAVEPOINT ──> 扩展事务缓冲层
#9 可编程性 ──> 独立最大工程（解析+执行+钩子+序列）
#10 CREATE VIEW 持久化 ──> ✅ 已完成
```

---

## 三、逐项实施计划

### #1 UNIQUE / CHECK / FOREIGN KEY / REFERENCES enforcement
- **目标**：建表声明的约束真正生效，而非报错或静默忽略。
- **现状**：route.rs/ddl.rs 现为「显式报错 + 指引」（已消除静默陷阱）。
- **路径**：
  - UNIQUE → 复用 #3 二级索引；写入时查索引冲突即拒（唯一冲突检测）。
  - CHECK → DML 写路径插入校验钩子，按表达式求值拒绝违例行。
  - FOREIGN KEY → 写时查被引用表主键/唯一索引存在性；需引用表可读（跨表读）。
  - REFERENCES 列选项 → 同 FK 处理。
- **关键文件**：`crates/pks-datafusion/src/router/route.rs`（约束解析收口）、`crates/pks-executor/src`（DML 校验钩子）、`crates/pks-storage`（索引查冲突）。
- **依赖**：#3（UNIQUE/FK 索引）、事务层（写入原子性）。
- **工期**：约束层本身 ~2–3 人周（含与 #3 联调）。
- **风险**：FK 级联（ON DELETE CASCADE）语义会放大范围，建议 MVP 仅做「存在性校验、无级联」。
- **验收**：`CREATE TABLE t(a INT UNIQUE)` 后插入重复值报错；`CHECK (a>0)` 拒绝违例；FK 子表插入孤儿行报错。

### #2 UPDATE SET 非字面量 / FROM / RETURNING / ORDER BY
- **目标**：补齐 `UPDATE...FROM`、UPDATE 结果 `RETURNING`、UPDATE `ORDER BY`（非标准但常见）。
- **现状**：`update_impl` 已支持 `SET a=a+1`、`SET x=7*6`（表达式赋值已可用）；`UPDATE...FROM/RETURNING/ORDER BY` 未支持。
- **路径**：
  - RETURNING → DF UPDATE 执行后，从受影响行投影出 RETURNING 列返回（包装 `RouteResult`）。~3–4 天。
  - ORDER BY → 非标准，建议评估后决定是否支持；若支持，先排序候选行再按 LIMIT 更新。~2 天。
  - UPDATE...FROM → 需 join 计划；DF 支持但 provider 需正确下沉；~1.5 人周。
- **关键文件**：`crates/pks-datafusion/src/router/`（UPDATE 改写）、DF provider update 路径。
- **依赖**：DF provider update 能力（已具备基础）。
- **工期**：~2.5–3 人周。
- **风险**：RETURNING 与事务回滚的交互需明确语义。
- **验收**：`UPDATE t SET b=t.b*2 RETURNING a,b` 返回更新后行；`UPDATE t SET x=1 FROM u WHERE t.id=u.id` 生效。

### #3 二级索引引擎（基石工程）
- **目标**：支持 `CREATE INDEX` / `DROP INDEX` 与查询下推索引扫描。
- **现状**：无二级索引引擎，DF 仅建逻辑计划、执行报 Unsupported。
- **路径**：
  - 索引存储：在 PAX 之上引入索引文件（建议 B+Tree 或 LSM，复用 `pks-bitcask` 的 hash/range 索引经验）。
  - 元数据：在 `entity_graph` 的 `EntityDef` 增加 `indexes: Vec<IndexDef>`，随 schema 持久化。
  - 维护：INSERT/UPDATE/DELETE 时增量更新索引；复用现有事务缓冲保证原子。
  - 下推：在 `PksSqlRouter` 计划阶段识别可用索引的谓词，改写为索引扫描子计划。
- **关键文件**：`crates/pks-storage`（索引存储）、`crates/pks-engine/src`（EntityDef 索引元数据）、`crates/pks-datafusion/src/router`（计划下推）。
- **依赖**：无（其他多项依赖它）。
- **工期**：**4–8 人周**（设计评审 + 存储 + 维护 + 下推 + 压测）。
- **风险**：索引与数据一致性在崩溃恢复下的保证是最大难点；建议先做「单列等值/范围索引」MVP。
- **验收**：大表 `WHERE indexed_col = ?` 走索引扫描且结果正确；索引随 DML 一致维护；重启后索引恢复。

### #4 ALTER DROP / CHANGE / MODIFY COLUMN（PAX 块重写，Plan53）
- **目标**：支持删除列、改列名、改列类型。
- **现状**：Plan53 已决策，需 PAX 块重写，未实现。
- **路径**：
  - 读取表全部块 → 按新 schema 投影/转换列 → 重写块 → 原子替换；大表分批+compaction。
  - 类型变更需值转换（如 INT→TEXT），失败行处理策略（报错回滚 / 截断）。
  - 在线性：写时双版本 schema，完成后再切。
- **关键文件**：`crates/pks-storage/src/columnar_store/block`（块重写）、`crates/pks-engine/src/alter.rs`（编排）、`entity_graph`（schema 切换）。
- **依赖**：块生命周期 API（已具备）。
- **工期**：**4–6 人周**。
- **风险**：大表重写期间的读写阻塞/一致性；建议先做「离线/锁表」模式 MVP。
- **验收**：`ALTER TABLE t DROP COLUMN c` / `MODIFY COLUMN c TEXT` 后数据与 schema 一致、查询正确。

### #5 ALTER 其余操作（补齐剩余项）
- **目标**：`ADD/DROP CONSTRAINT`、`ADD FOREIGN KEY`、`ADD/DROP PRIMARY KEY` 生效。
- **现状**：`SetNotNull/DropNotNull/SetDefault/DropDefault` 已实现；约束类仍 `_ =>` 拒绝。
- **路径**：
  - ADD UNIQUE / ADD PRIMARY KEY → 复用 #3 索引；PK 变更需重写行 key 映射。
  - ADD FOREIGN KEY → 复用 #1 FK 校验；建约束时全表校验既有数据。
  - DROP CONSTRAINT → 删除 `entity_graph` 中对应约束元数据 + 索引。
- **关键文件**：`crates/pks-engine/src/alter.rs`、`crates/pks-datafusion/src/router/route.rs`。
- **依赖**：#3、#1。
- **工期**：~1–2 人周（依赖就绪后）。
- **验收**：`ALTER TABLE t ADD CONSTRAINT uq UNIQUE(a)` 生效并拒绝重复；`ADD FOREIGN KEY` 全表校验。

### #6 MERGE INTO / ON CONFLICT DO UPDATE
- **目标**：支持 MERGE 与 upsert 冲突更新。
- **现状**：DF 可规划 MERGE 但 provider 无 `merge_insert`；`INSERT OR REPLACE`（按 PK upsert）已可用。
- **路径**：
  - 在 PAX `TableProvider` 实现 `merge_insert`：定义匹配键（PK/唯一索引）、插入/更新/删除动作。
  - 路由层将 `ON CONFLICT DO UPDATE` 翻译为 merge_insert；`MERGE` 语句翻译为多动作 merge。
- **关键文件**：`crates/pks-storage/src/pax_backend/backend_impl`（merge_insert）、`crates/pks-datafusion/src`（MERGE 改写）。
- **依赖**：#3（匹配键常用唯一索引）。
- **工期**：~2–4 人周。
- **风险**：merge 的「匹配后再更新」需读的快照隔离，与事务层交互需设计。
- **验收**：`INSERT ... ON CONFLICT(pk) DO UPDATE SET` 正确 upsert；`MERGE` 按源表同步目标表。

### #7 GRANT / REVOKE（SQL 直连 RBAC）
- **目标**：`GRANT/REVOKE` 经 SQL 真正修改 RBAC，而非报错。
- **现状**：route.rs 显式拒绝并指引 admin API。
- **路径**：
  - 在 `PksSqlRouter` 解析 `Statement::Grant/Revoke` 后，调用 `pks-auth` RBAC `registry.grant_permission/revoke_permission`（已就绪）。
  - 角色/权限粒度对齐现有 RBAC 模型；校验被授权主体与权限存在性。
  - 审计：授权变更入审计日志（现有 audit 钩子）。
- **关键文件**：`crates/pks-datafusion/src/router/route.rs`、`crates/pks-auth/src/rbac/registry.rs`。
- **依赖**：无（直连核心库）。
- **工期**：~1–1.5 人周。
- **风险**：SQL 权限模型与现有 admin API 权限模型需保持一致（避免双轨漂移）。
- **验收**：`GRANT SELECT ON t TO role_x` 后该角色确有读权限；`REVOKE` 生效。

### #8 SAVEPOINT / 嵌套事务 / 游标
- **目标**：支持 `SAVEPOINT`/部分回滚、`DECLARE CURSOR`/`FETCH`。
- **现状**：跨请求 BEGIN/COMMIT/ROLLBACK 已支持；SAVEPOINT/游标未实现。
- **路径**：
  - SAVEPOINT → 在事务缓冲层加 savepoint 栈，回滚到指定点（释放其后缓冲的写）；需扩展 `txn_id` 模型支持嵌套。
  - 游标 → 服务端持有结果集句柄（游标 id → 分页迭代器），`FETCH` 取后续批次。
- **关键文件**：`crates/pks-executor/src`（事务缓冲）、`crates/pks-datafusion/src/router`（游标语句）。
- **依赖**：事务层（已具备基础）。
- **工期**：~2–3 人周。
- **风险**：游标与事务隔离级别的交互；建议 MVP 游标为「读快照、不可更新」。
- **验收**：`SAVEPOINT s1; ... ROLLBACK TO s1` 仅回滚到 s1；`DECLARE c CURSOR FOR SELECT...; FETCH c` 分页取数。

### #9 存储过程 / 函数 / 触发器 / 事件 / SEQUENCE
- **目标**：支持过程化 SQL、UDF、DML 触发器、定时事件、序列生成器。
- **现状**：全仓无痕迹，纯从零。
- **路径（建议拆子项目）**：
  - SEQUENCE → 先做（最简单）：自增序列生成器（持久化 nextval），`CREATE SEQUENCE`/`nextval()`。
  - UDF → 注册标量/聚合函数到 DF（已有 UDF 注册通道），支持 SQL 或嵌入式过程体。
  - 触发器 → 在 DML 钩子（现有 audit/write_logger 钩子机制）上挂载用户过程，BEFORE/AFTER 行级。
  - 存储过程 / 事件 → 需过程化执行引擎（控制流、变量、循环），工作量最大。
- **关键文件**：`crates/pks-datafusion/src`（UDF 注册）、`crates/pks-executor/src/hooks`（触发器挂载）、新增过程执行引擎 crate。
- **依赖**：无（触发器依赖 #1 的 DML 钩子稳定性）。
- **工期**：**8–16 人周**（SEQUENCE ~1wk，UDF ~2wk，触发器 ~3wk，存储过程/事件 ~6–10wk）。
- **风险**：过程化执行引擎是独立子系统；建议分期，先 SEQUENCE+UDF，触发器次之，存储过程最后。
- **验收**：`CREATE SEQUENCE s; nextval(s)` 递增；`CREATE TRIGGER` 在 INSERT 后写审计侧表；`CREATE PROCEDURE` 可被 `CALL` 执行。

### #10 CREATE VIEW 持久化
- ✅ **已完成**：router 接线（CreateView / Drop{View}）+ `db.create_view/drop_view` 落盘 `views.json`（persist 根目录，非 schemas/）+ `ensure_views_registered` 跨重启重注册；2 个集成测试通过。

---

## 四、分期路线图（里程碑）

| 里程碑 | 包含项 | 交付物 | 估计工期 |
|--------|--------|--------|----------|
| **M1 低风险真功能** | #7 GRANT/REVOKE、#10(已完)、#2 RETURNING/ORDER BY | GRANT/REVOKE 生效、UPDATE 返回结果 | ~2.5–3.5 人周 |
| **M2 索引基石** | #3 二级索引（MVP：单列等值/范围） | 索引创建/维护/下推 | ~4–8 人周 |
| **M3 约束与 ALTER** | #1(UNIQUE/CHECK/FK)、#5(剩余 ALTER) | 约束生效、ALTER 约束类生效 | ~3–5 人周（依赖 M2） |
| **M4 列重写** | #4 PAX 列 ALTER | DROP/MODIFY/CHANGE COLUMN | ~4–6 人周 |
| **M5 MERGE** | #6 MERGE/ON CONFLICT | upsert/merge 生效 | ~2–4 人周（依赖 M2） |
| **M6 事务增强** | #8 SAVEPOINT/游标 | 部分回滚、服务端游标 | ~2–3 人周 |
| **M7 可编程性** | #9 SEQUENCE→UDF→触发器→存储过程/事件 | 分期交付 | ~8–16 人周 |
| **M8 UPDATE FROM** | #2 UPDATE...FROM | join 更新 | ~1.5 人周（可并入 M1） |

**关键路径**：M2（索引）→ M3（约束）→ M5（MERGE）；M4 独立；M7 最长尾。

---

## 五、总体估算与跨项风险

- **总工期**：约 **30–50 人周**（单工程师，不含大规模 QA/压测/文档）。4 项引擎级（#3/#4/#6/#9）占 ~60–70%。
- **最大风险**：
  1. #3 索引崩溃恢复一致性（建议先用 bitcask 日志保证 WAL）。
  2. #4 大表重写的在线性（建议 MVP 锁表）。
  3. #9 过程化引擎是独立子系统，易膨胀（务必分期、先 SEQUENCE）。
  4. 双入口（HTTP / pgwire）一致性：每项须同时在 `route.rs` 与 `sql-compat/ddl.rs` 收口，避免再次分叉。
- **建议**：按 M1→M2→M3→M4→M5→M6→M7 顺序推进；M1 立即可启动且风险低，可先出可见成果。

---

## 六、即刻可启动项（无需等待重型基建）

若想尽快看到「真功能」落地，以下三项**不依赖任何引擎级工程**，可立即开工：
1. **#7 GRANT/REVOKE**（直连 pks-auth RBAC，~1–1.5 周）
2. **#2 RETURNING / ORDER BY / UPDATE...FROM**（DF 侧包装，~2.5–3 周）
3. **#8 SAVEPOINT**（扩展事务缓冲，~2–3 周）

其余项（#1/#3/#4/#5/#6/#9）按上述里程碑推进。
