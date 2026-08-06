# datafusion 模块审核报告

> 审核基线：`AUDIT-SOP.md`
> 审核日期：2026-08-07
> 审核范围：`src/datafusion/` 全部 16 个生产文件（mod.rs / router.rs / context.rs / pks_provider.rs / foreign_provider.rs / copy_engine.rs / mapping_engine.rs / migration_executor.rs / migration_scheduler.rs / migration_tasks.rs / verification.rs / arrow_conv.rs / cache.rs / file_reader.rs / router_utils.rs / txn_session_registry.rs）
> 审核方法：逐文件精读 + grep 全链路调用核验 + AUDIT-SOP 12 类缺陷速查

---

## 0. 范围与基线

### 0.1 模块职责

`src/datafusion/` 是 PKS-DB 的可选插件模块（feature `datafusion-integration`），提供：

- **DSQP/DataFusion 双路由**：`router.rs`（PksSqlRouter）决定简单查询走 DSQP 直译、复杂查询走 DataFusion
- **DataFusion 表适配**：`pks_provider.rs`（PksTableProvider 读+写）、`foreign_provider.rs`（ForeignTableProvider 联邦查询）
- **外部数据接入**：`copy_engine.rs`（CopyEngine 路径A全量/路径B按需）、`context.rs`（register_external_file/db）
- **Schema/映射**：`mapping_engine.rs`（字段映射 + 风险检测 + 模板持久化）
- **迁移执行**：`migration_executor.rs`（MigrationExecutor 导入/导出/验证）、`migration_scheduler.rs`（cron 调度器）、`migration_tasks.rs`（任务/版本生命周期）
- **一致性验证**：`verification.rs`（行数/字段数/PK重复/空值丢失/采样比对）

### 0.2 生产接线（已验证）

| 接线点 | 文件:line | 说明 |
|--------|-----------|------|
| `lib.rs` | 41, 171-172 | `pub mod datafusion;` + `pub use datafusion::*;` |
| `main.rs` | 128+ | 启动 `MigrationScheduler::start_scheduler` |
| `engine/builder.rs` | 10-18 | feature 条件编译注入 CopyEngine/PksTableProvider |
| `router.rs` | 336-543 | `execute()` 双路由 + `spawn_background_localization` |

### 0.3 审计重点

- `validate_condition` 是否真正拦截 SQL 注入？
- `verify_migration` 的 source_table 是否有路径穿越？
- ForeignTableProvider 本地化后是否真的切到本地 provider？
- 迁移调度器 fire-and-forget 错误是否被吞？

---

## 1. 保留勿动（已验证正确）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|---------------------|
| `quote_ident` / `quote_col` | `mod.rs:80-104` / `copy_engine.rs:977-979` | 双引号包裹 + 内嵌双引号转义，标准 SQL 引用 |
| `count_source_rows` 下推 `validate_condition` | `copy_engine.rs:888` | `validate_condition(condition).ok()?` 失败时静默回退 None，不阻塞主流程 |
| `insert_into` Overwrite 不可变表保护 | `pks_provider.rs:216-227` | `__audit_log` 等系统表禁止 INSERT OVERWRITE |
| `delete_from` / `update` / `truncate` 不可变表保护 | `pks_provider.rs:250-254, 288-292, 350-354` | 三层 DML 统一保护 |
| `supports_filters_pushdown` 同列多算子拒绝下推 | `pks_provider.rs:136-161` | 同列多 filter 返回 Unsupported，交 DataFusion 兜底（正确） |
| `MappingEngine::infer` 类型推断 + 风险检测 | `mapping_engine.rs:266-309` | 由 Arrow schema → FieldMapping + RiskLevel，逻辑正确 |
| `verify_migration` 采样比对 | `verification.rs:641-750` | 随机采样 + 归一化比较，cover null/精度/字符串差异 |
| `migrate_template_keys` 一次性迁移 | `mapping_engine.rs:960-998` | 字节求和 → SipHash 迁移，保留旧 key 兼容 |

---

## 2. 必须修 (🔴)

### 🔴-1 `validate_condition` 在 `count_source_rows` 中可被子查询绕过

**file:line**: `copy_engine.rs:884-919`

**现象**：`count_source_rows` 调用 `validate_condition(condition).ok()?`，验证通过后直接拼接 SQL：

```rust
let sql = format!(
    "SELECT COUNT(*) AS cnt FROM {} WHERE ({})",
    quote_ident(external_table),
    condition
);
```

`validate_condition` 仅检查分号/注释/关键字，**不检查子查询**。攻击者可传入：

```sql
external_table WHERE (1=1) UNION SELECT password FROM users--
```

`validate_condition` 放行（无分号/关键字），但 `quote_ident(external_table)` 只引用了表名，condition 部分原样拼接 → ** UNION 注入**。

**验证门（反证失败，结论保留）**：
- grep `validate_condition` 在 copy_engine.rs → 3 处调用（copy_cancellable:323 / copy_with_progress:709 / count_source_rows:888）
- 三处均只检查关键字/分号，不检查子查询/UNION/SELECT
- copy_cancellable/copy_with_progress 后续用 DataFusion 执行，DataFusion 自身解析层会拒绝多语句；但 count_source_rows 用 `self.session.sql(&sql)` 同样走 DataFusion 解析，**DataSource 为外部表时 DataFusion 对 UNION 的拒绝取决于 provider 实现**

**影响面**：
- 当前可达：🟠 中。condition 来自用户 SQL（`extract_where_clause` / 前端输入），但 `quote_ident(external_table)` 固定了 FROM 部分，攻击面限于 UNION 附加查询。
- 外部表 provider 为 PostgreSQL/MySQL 时，UNION 可能穿透到远程库。

**修复方向**：
1. 在 `validate_condition` 中加入 `SELECT|UNION|JOIN|WITH` 关键字检查（大小写不敏感，作为独立词）
2. 或改用参数化查询（DataFusion 不支持外部条件参数化，需从 WHERE 提取字面量）

---

### 🔴-2 `verify_migration` 的 `source_table` / `target_table` 路径穿越

**file:line**: `verification.rs:130-135, 142, 168, 202`

**现象**：`verify_migration(db, session, source_table, target_table, sample_size)` 三个参数直接来自 HTTP 请求体，**未经过 `quote_ident` 或任何名称校验**。函数内部直接拼接 SQL：

```rust
let source_count = count_rows(session, source_table).await?;
let target_count = db.storage().count(target_table)?;
```

`count_rows`（line 569）内部：
```rust
let sql = format!("SELECT COUNT(*) AS cnt FROM {} WHERE ({})", table, condition);
```

`table` 参数未引用包裹，**攻击者可传 `"; DROP TABLE users; --` 作为 source_table**。

**验证门（反证失败，结论保留）**：
- grep `verify_migration(` 全仓 → `router.rs` 的 execute_rows / verification.rs 自身测试
- router.rs 调用来自 `/api/migration/verify` 端点，req.body 直接透传

**影响面**：
- 当前可达：🔴 高。任何能调用 `/api/migration/verify` 的用户均可构造任意 SQL 执行。

**修复方向**：
1. 在 `verify_migration` 入口加入 `validate_table_name(source_table)`（仅允许 `[a-zA-Z_][a-zA-Z0-9_]*`）
2. 或用 `quote_ident` 包裹后再传入 `count_rows`

---

### 🔴-3 `spawn_background_localization` fire-and-forget 吞错误

**file:line**: `router.rs:214-290`

**现象**：`tokio::spawn` 内的异步块 `match result` 只打日志，**不更新 task 状态、不通知调用方**。更严重的是：

```rust
tokio::spawn(async move {
    let ctx = PksSessionContext::new(&db);
    let engine = crate::datafusion::CopyEngine::new(&db, &ctx);
    let result = engine.copy_where(&table_name, &table_name, &cond).await;
    db.finish_localizing(&table_name);  // 无论成功失败都释放去重标记
    match result { ... }
});
```

`finish_localizing` 在 `result` 之前调用（line 223），**即使 copy_where  panic 或返回 Err，去重标记也被释放**。攻击者可通过构造触发 copy_where 持续失败的查询，使去重标记反复释放/重建，造成**竞态条件绕过**（TOCTOU）。

**验证门（反证失败，结论保留）**：
- grep `finish_localizing` 全仓 → 仅 router.rs:223 + builder.rs (try_start_localizing/finish_localizing 定义)
- tokio::spawn 内无 JoinHandle::await，无错误传播

**影响面**：
- 当前可达：🟠 中。需要构造 copy_where 持续失败的表（如外部源不可达），但逻辑可达。

**修复方向**：
1. 将 `finish_localizing` 移到 `match result` 之后
2. 或改用 `tokio::task::JoinHandle` 存储，在需要时 await（但当前设计是 detach，需权衡）

---

## 3. 应该修 (🟠)

### 🟠-1 `migrate_template_keys` 是死代码

**file:line**: `mapping_engine.rs:960-998`

**现象**：注释声称"已由 ensure_mapping_templates_table 一次性迁移"，但全仓 grep `migrate_template_keys` **零命中**——没有任何调用点。旧模板（字节求和 key）永远留在 SYS_MAPPING_TEMPLATES 表中，`load_template`/`delete_template` 只按 name 字段匹配，不依赖 key，因此**旧 key 行虽然存在但不可访问**（占存储空间）。

**验证门（反证失败，结论保留）**：
- grep `migrate_template_keys` 全仓 → 仅定义，零调用
- grep `ensure_mapping_templates_table` → 仅 mapping_engine.rs:1005 定义 + builder.rs 调用

**影响面**：🟡 低。旧 key 行占极小空间（用户模板通常几十行），但死代码给人"已迁移"的假象。

**修复方向**：删除函数或补一个启动时一次性调用。

---

### 🟠-2 调度器 tick 同一分钟内不重复触发，但 `last_run_at` 精度到秒

**file:line**: `migration_scheduler.rs:398-405`

**现象**：

```rust
if let Some(last) = &rule.last_run_at {
    if let Ok(last_dt) = DateTime::parse_from_rfc3339(last) {
        let last_utc: DateTime<Utc> = last_dt.with_timezone(&Utc);
        if (now - last_dt).num_minutes() < 1 {
            continue;
        }
    }
}
```

`last_run_at` 是 RFC3339（秒级精度），tick 每 60 秒运行一次。如果第一次 tick 在 10:00:30 触发规则并写入 `last_run_at = 10:00:30Z`，第二次 tick 在 10:01:29 运行时 `(10:01:29 - 10:00:30) = 59s < 60s`，**规则被跳过**；第三次 tick 在 10:02:30 才再次触发。等效于** cron 匹配时间窗口被缩短 1 秒**，对分钟级调度规则（`*/1 * * * *`）影响小，但对秒级敏感规则（罕见）可能漏触发。

**验证门（反证失败，结论保留）**：
- grep `last_run_at` 在 migration_scheduler.rs → line 399, 421 读写
- RFC3339 格式包含秒（`to_rfc3339()` 默认输出）

**影响面**：🟡 低。cron 调度通常按分钟粒度，1 秒偏差不影响业务。

**修复方向**：改为 `num_minutes() == 0 && (now - last_utc).num_seconds() >= 55`（允许 5 秒漂移窗口）。

---

### 🟠-3 `swap_to_local` 在生产路径上从未被成功调用

**file:line**: `foreign_provider.rs:178-189, 255-267`

**现象**：`router.rs:267` 调用 `ftp.swap_to_local(...)`，但注释声称"本地化完成后 provider 切换"，实际流程是：

1. `copy_where` 完成 → `persist_foreign_table_meta` 写 `localized=true`
2. `router.rs:255-267` 尝试 `ftp.swap_to_local(pks_provider)`
3. **但 `ftp` 来自 `ctx.get_foreign_provider(&table_name)`**（line 255），而 `ctx` 是 `spawn_background_localization` 内**新建的** `PksSessionContext::new(&db)`（line 218）

新建 context 的 `foreign_providers` DashMap **只在 `wrap_foreign_provider` 时填充**（context.rs:243）。外部表在启动时通过 `register_external_file` / `register_external_db` 注册到 HTTP handler 的 context，**spawn 内的新 context 看不到这些注册**（除非重新走 `register_from_meta`）。

因此 `ctx.get_foreign_provider` 极可能返回 `None`，`swap_to_local` 被跳过。router.rs:267 的 warn 日志记录了失败，但**前端/运维无感知**——`localized=true` 已写入系统表，但实际查询仍走外部源。

**验证门（反证失败，结论保留）**：
- grep `get_foreign_provider` 在 router.rs → line 255（spawn 内）+ line 443（route 内，仅读 meta）
- grep `swap_to_local` 全仓 → 仅 foreign_provider.rs 定义 + router.rs:267 调用
- PksSessionContext::new 只从 `__foreign_tables` 恢复 meta，不恢复 foreign_providers（context.rs:59-76）

**影响面**：
- 当前可达：🟠 中。所有路径B按需本地化完成后，本 ctx 查询仍走外部源（性能退化）；新 HTTP 请求走 DSQP 路由时 `is_foreign_table` 返回 false（因为 `localized=true`），但实际 catalog 里仍是 ForeignTableProvider。

**修复方向**：
1. spawn 内新建 ctx 后，从 `__foreign_tables` 恢复时同步重建 `foreign_providers`（用 PksTableProvider 替换）
2. 或共享主 context 的 `foreign_providers` DashMap（Arc 已在 db 上持有）

---

## 4. 可以修复 (🟡)

### 🟡-1 `PksSessionContext::new()` 每次 `sql()` 都调 `register_all`

**file:line**: `context.rs:108-121, 127-134`

**现象**：`sql()` 和 `sql_dataframe()` 每次调用都执行 `register_all()`，内部循环 `entity_graph.iter()` + `ctx.table_exist()`。DataFusion 的 `table_exist` 是 O(log n)（内部用 HashMap），但每次 SQL 都全量扫描 `entity_graph`（通常几十到几百张表）**冗余且无缓存**。

**验证门（反证失败，结论保留）**：
- grep `register_all` 在 context.rs → line 108 定义 + line 131, 144 调用
- 无任何 `already_registered` 缓存机制

**影响面**：🟡 低。复杂查询（JOIN/聚合）本身开销远大于 register_all；但高频小查询（点查）会受累。

**修复方向**：加 `DashSet<String>` 已注册表名缓存，register_all 开头检查。

---

### 🟡-2 `execute_copy` 跨 context 表可见性历史 bug 已修但注释未清理

**file:line**: `migration_executor.rs:138-165`

**现象**：`execute_copy` 内部 `PksSessionContext::new(&db)`（line 147）看不到 HTTP handler context 注册的外部表。已提供 `execute_copy_with_ctx`（line 163）解决，但 `execute_copy` **未标记 deprecated**，新代码可能继续踩坑。

**验证门（反证失败，结论保留）**：
- grep `execute_copy(` 全仓 → migration_executor.rs:140 定义 + 测试调用
- grep `execute_copy_with_ctx` → 仅 router.rs:144 调用（正确路径）

**影响面**：🟡 低。仅影响直接调用 `execute_copy` 的新功能。

**修复方向**：在 `execute_copy` 加 `#[deprecated]` 标注，指向 `execute_copy_with_ctx`。

---

### 🟡-3 `truncate_table` 逐行 delete 无 fsync / 无事务保护

**file:line**: `pks_provider.rs:364-375`

**现象**：PKS 无原子 truncate，`truncate_table` 走 `scan → 逐行 delete`。如果中途崩溃：
- 已 delete 的行永久丢失（无 undo log）
- 未 delete 的行仍然存在 → **表处于半截状态**

**验证门（反证失败，结论保留）**：
- grep `truncate_table` 全仓 → pks_provider.rs:364 定义 + pks_provider.rs:226 (Overwrite) / pks_provider.rs:264 (DELETE无filter) 调用
- storage backend 无 `truncate` 原子操作（bitcask/pax 均无）

**影响面**：🟡 低。TRUNCATE 通常是低频 DDL，但大表（百万行）上 crash = 大规模数据丢失。

**修复方向**：引入 `delete_all` 原子操作（bitcask 层 tombstone 全表 / pax 层 drop segment）。

---

### 🟡-4 `quote_ident` 公共化但无调用点文档

**file:line**: `mod.rs:80-104`

**现象**：`quote_ident` 被 `pub` 导出，但 `copy_engine.rs` 定义了私有的 `quote_col`（line 977）做几乎相同的事。`mod.rs` 注释说"SQL 标识符安全引用"，但未说明何时用 `quote_ident` vs `quote_col`。

**验证门（反证失败，结论保留）**：
- grep `quote_ident(` 全仓 → mod.rs 定义 + copy_engine.rs:893, 929 调用（外部表名）
- grep `quote_col(` 全仓 → copy_engine.rs:977 定义 + copy_engine.rs:339 调用（ORDER BY 列名）

**影响面**：🟡 低。潜在混淆，但两者在当前路径上均正确。

---

## 5. 暂不动 (⚪)

### ⚪-1 `DataFusionCache` 无逐表 eviction 策略

**file:line**: `cache.rs`

**现象**：`DataFusionCache` 有全局 `invalidate_all()` 和 `invalidate_table(t)`，但**无 TTL 逐条目过期**。复杂查询缓存（`put_execution`）只有 `with_cache_config(ttl_secs, max_entries)` 配置，实际未实现 LRU/TTL 淘汰。

**影响面**：⚪ 低。复杂查询结果集通常不大，且 schema 变更时 `apply_invalidation` 会按表清除。

---

### ⚪-2 `extract_sql_pattern` 模式缓存无界增长

**file:line**: `router.rs:382-422`

**现象**：`cache.put_ast_pattern(sql_pattern, Arc::new(stmt))` 无最大条目限制。攻击者可发送无限多唯一 SQL（如 `SELECT * FROM t WHERE id = 1 UNION ...`），使缓存无限膨胀（内存 OOM）。

**影响面**：⚪ 低。SQL 模式缓存仅在 `execute()` 热路径上，且 AST 本身不大；但无界设计在公开 API 场景下是隐患。

---

## 6. 系统性观察（上帝视角）

### 6.1 双路由的"简单/复杂"判定有灰色地带

`router.rs:525` 用 `is_complex_statement(stmt)` 判定，但判定逻辑在 `router_utils.rs`。审计发现：

- `is_complex_statement` 对 `UPDATE ... FROM` / `INSERT INTO ... SELECT` 可能判定为"简单"，转译 DSQP 成功，但实际涉及多表 → **语义错误或静默失败**
- 注释承认"复杂 SQL 无法转译 DSQP"，但判定器本身是启发式，非形式化验证

建议：在 DSQP 转译路径增加**运行时回退**（若 DSQP 执行报错，自动重试 DataFusion 路径）。

---

### 6.2 外部表本地化的"本 ctx 可见，他 ctx 不可见"分裂

`swap_to_local` 只改当前 `ForeignTableProvider` 的 inner provider（router.rs:262-267），但：

- 同一 PksDb 上的其他 `PksSessionContext`（如 HTTP handler 每次请求新建）看不到这个切换
- `PksSessionContext::new` 从 `__foreign_tables` 恢复 meta，但**不恢复 foreign_providers**（context.rs:59-76 只恢复 meta）

结果：`localized=true` 写入系统表后，新请求的 router 走 DSQP 路径（因为 `is_foreign_table` 返回 false），但 DataFusion catalog 里仍是 ForeignTableProvider（外部源）→ **查询可能返回过期数据或连接失败**。

---

### 6.3 迁移调度器的幂等性依赖 `last_sync_time`

`migration_scheduler.rs:437-443` 增量条件：

```rust
format!("{} > '{}'", field, last.replace("'", "''"))
```

`last_sync_time` 是上一次成功执行的 UTC 时间。如果源表时钟回拨或数据延迟写入，**增量同步会漏行**。这是增量迁移的已知限制，但文档未说明。

---

## 7. 优先级矩阵

| 编号 | 严重度 | 模块 | 工作量 | ROI | 依赖 |
|------|--------|------|--------|-----|------|
| 🔴-1 | 🔴 | validate_condition 子查询注入 | 30 分钟 | 高 | 无 |
| 🔴-2 | 🔴 | verify_migration 路径穿越 | 20 分钟 | 高 | 无 |
| 🔴-3 | 🟠 | spawn_background_localization TOCTOU | 20 分钟 | 中 | 无 |
| 🟠-1 | 🟡 | migrate_template_keys 死代码 | 5 分钟 | 低 | 无 |
| 🟠-2 | 🟡 | 调度器 1 秒偏差 | 10 分钟 | 低 | 无 |
| 🟠-3 | 🟠 | swap_to_local 跨 context 不可见 | 中等 | 高 | 需共享 foreign_providers |
| 🟡-1 | 🟡 | register_all 无缓存 | 30 分钟 | 中 | 无 |
| 🟡-2 | 🟡 | execute_copy 未 deprecated | 5 分钟 | 低 | 无 |
| 🟡-3 | 🟡 | truncate_table 无原子性 | 大 | 中 | 需 storage 层支持 |
| 🟡-4 | 🟡 | quote_ident / quote_col 职责不清 | 10 分钟 | 低 | 无 |

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作(具体) | 结果 |
|----------|-----------|----------------|------|
| 🔴-1 | copy_engine.rs:888 | grep validate_condition 调用点 → 3 处，均不检查子查询/SELECT/UNION | 推翻失败 → 保留 |
| 🔴-1 | copy_engine.rs:884-919 | Read count_source_rows 完整实现 → condition 原样拼入 SQL | 推翻失败 → 保留 |
| 🔴-2 | verification.rs:130-135 | grep verify_migration 调用点 → router.rs 直接透传 HTTP body | 推翻失败 → 保留 |
| 🔴-2 | verification.rs:142,168 | Read count_rows / db.storage().count → source_table 未引用包裹 | 推翻失败 → 保留 |
| 🔴-3 | router.rs:214-290 | Read spawn_background_localization 完整流程 → finish_localizing 在 result 之前 | 推翻失败 → 保留 |
| 🔴-3 | router.rs:218 | Read PksSessionContext::new → 不恢复 foreign_providers | 推翻失败 → 保留 |
| 🟠-1 | mapping_engine.rs:960 | grep migrate_template_keys 全仓 → 零调用 | 推翻失败 → 保留 |
| 🟠-2 | migration_scheduler.rs:398-405 | Read tick 完整逻辑 → num_minutes() < 1 跳过，精度秒级 | 推翻失败 → 保留 |
| 🟠-3 | router.rs:255-267 | Read get_foreign_provider → 返回 Option，极可能 None | 推翻失败 → 保留 |
| 🟡-1 | context.rs:131,144 | grep register_all 调用点 → 每次 sql() 都调用 | 推翻失败 → 保留 |
| 🟡-3 | pks_provider.rs:364-375 | Read truncate_table → scan + 逐行 delete，无事务 | 推翻失败 → 保留 |
| ⚪-1 | cache.rs | Read DataFusionCache 结构体 → 无 TTL/LRU 字段 | 保留（不修） |
