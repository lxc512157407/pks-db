# mcp/admin 审计报告

> **审核日期**: 2026-08-07
> **审核范围**: `src/mcp/admin/` 10 文件（cluster/config/crypto/export/gpu/import/migration/mod/system/transql）
> **审核方法**: AUDIT-SOP.md 逐文件源码精读 + 交叉引用外部调用链
> **总行数**: ~1,800 行（含 1,846 行 import.rs）

---

## 模块概览

`mcp/admin` 为 Dashboard 提供 RESTful 管理 API 端点。所有路由在 `src/mcp/http.rs` 中注册，**每条路由均通过 `check_auth(&req, api_key)` 做 API Key 认证**（铁律 20），认证通过后才调用对应 handler。

| 文件 | 端点 | 功能 |
|------|------|------|
| system.rs | `/api/info`, `/api/health`, `/api/metrics` | 系统信息/健康检查/性能指标 |
| config.rs | `/api/config`, `/api/config/reload` | 配置读写/热切换 |
| cluster.rs | `/api/cluster` | 分布式集群拓扑 |
| crypto.rs | `/api/crypto`, `/api/crypto/sm{2,3,4,9}` | 国密算法自检 |
| gpu.rs | `/api/gpu`, `/api/gpu/thresholds` | GPU 加速状态/阈值 |
| export.rs | `/api/export/table`, `/api/export/query` | CSV/JSON/XLSX/Parquet 导出 |
| import.rs | `/api/import/upload/preview/execute`, `/api/foreign/*`, `/api/mapping/templates/*`, `/api/migration/tasks/*`, `/api/audit` | 文件上传/导入/联邦查询/模板/迁移任务/审计日志 |
| migration.rs | `/api/migration/verify`, `/api/migration/execute`, `/api/migration/schedules`, `/api/migration/versions`, `/api/migration/versions/rollback` | 迁移验证/执行/调度/版本/回滚 |
| transql.rs | `/api/transql` | TransQL 推理引擎状态 |

---

## 发现

### 🟠-1: `copy_cancellable` 未引号包裹 `external_table`（SQL 注入）

**位置**: `src/datafusion/copy_engine.rs:396-398`

```rust
// copy_cancellable() 内部
let sql = format!(
    "SELECT * FROM {} WHERE {}{}",
    external_table, condition, order_clause  // ← external_table 未引号包裹
);
```

**对比**：同文件 `copy_with_progress()` 在 `:764` 正确使用了 `quote_col(external_table)`：
```rust
let sql = format!(
    "SELECT * FROM {} WHERE {}",
    quote_col(external_table),  // ← 正确引号
    condition
);
```

**调用链**：
- `mcp/admin/import.rs:615` → `MigrationExecutor::execute_copy_with_ctx` → `run_copy_core` → `copy_engine.copy_cancellable(external_table, ...)`
- `mcp/admin/migration.rs:341` → `MigrationExecutor::execute_import` → `copy_engine.copy_cancellable("__migration_source", ...)`

**当前暴露面**：受限。`external_table` 在现有调用方中均为硬编码或系统生成（`"__import_source"`, `"__migration_source"`, `"db_import_{timestamp}"`），不含用户输入。但 `copy_cancellable` 是 `pub` 方法，若未来调用方传入用户控制的表名，则可通过子查询注入（如 `(SELECT * FROM secret) /*` 作为表名）。

**AUDIT-SOP 验证**：
- `validate_condition(condition)` 在 `:375` 拦截分号/注释/DDL，但无法约束 `external_table`。
- `order_clause` 由 `entity.fields` 经 `quote_col` 转义，安全。

**修复建议**：在 `copy_engine.rs:396` 对 `external_table` 使用 `quote_col()`（与 `copy_with_progress` 一致）。注意 `quote_col` 不按 `.` 拆分，若需支持 `schema.table` 应改用 `quote_ident`。

---

### 🟡-1: `handle_version_rollback` 执行存储的 SQL 脚本无重验证

**位置**: `src/datafusion/migration_tasks.rs:449` ← 被 `mcp/admin/migration.rs:560` 调用

```rust
// migration_tasks.rs:449
ctx.sql(&script)  // script 来自 MigrationVersion.rollback_script
    .await
    .map_err(...)?;
```

`rollback_script` 由 `VersionMeta::db_import` 生成（`migration_executor.rs:53-56`）：
```rust
rollback_script: Some(format!(
    "DELETE FROM {} WHERE 1=1",
    quote_ident(target_table)  // ← 生成时已引号包裹
)),
```

生成时使用了 `quote_ident`，脚本本身安全。但执行时**不再验证**——若攻击者能直接修改 `MigrationVersion` 存储记录（通过 PKS 内部写入系统表），可注入任意 SQL。

**缓解**：需要数据库写权限才能篡改系统表，门槛较高。

**修复建议**：执行前对 `rollback_script` 做白名单校验（至少拦截 DDL/多语句/注释）。

---

### 🟡-2: `handle_import_upload` 临时文件 TOCTOU 竞态

**位置**: `src/mcp/admin/import.rs:109-125`

```rust
let tmp_name = format!(
    "upload_{}_{}{}",
    chrono::Utc::now().format("%Y%m%d%H%M%S"),
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0),
    ext
);
let tmp_path = std::env::temp_dir().join(&tmp_name);
if let Err(e) = std::fs::write(&tmp_path, &bytes) { ... }
```

文件名由 `timestamp_subsec_nanos` 构成，在共享主机上可预测。攻击者可在 `std::fs::write` 前预创建同名符号链接，将上传文件重定向到任意位置。

**缓解**：Windows 创建符号链接需管理员权限；Unix `/tmp` 通常有 sticky bit。

**修复建议**：使用 `NamedTempFile::new()` 原子创建（项目已有 `tempfile` 依赖）。

---

### 🟡-3: SM4 自检端点 `decrypt_ok` 未被返回

**位置**: `src/mcp/admin/crypto.rs:170-175`

```rust
let decrypted = cipher.decrypt_cbc(&[0u8; 16], &ct);
let decrypt_ok = decrypted.as_deref() == Some(pt);
// decrypt_ok 计算了但从未出现在响应中
```

响应包含 `ciphertext_hex`, `key_hex`, `plaintext`，但**不含 `decrypt_ok`**。若 SM4 加解密实现有 bug，该端点不会报错——自检端点失去意义。

**修复建议**：在 `data` JSON 中增加 `"decrypt_roundtrip_ok": decrypt_ok`。

---

### 🟡-4: SM2 密钥对每次请求重新生成（性能）

**位置**: `src/mcp/admin/crypto.rs:216`

```rust
let keypair = match Sm2KeyPair::generate() { ... };
```

每次请求都重新生成 SM2 密钥对（涉及大数运算），耗时较长。此端点用于 dashboard 自检，非攻击面，但高频调用会造成不必要的 CPU 消耗。

**修复建议**：缓存密钥对或使用固定测试密钥对。

---

## 已确认安全的设计

1. **API Key 认证全覆盖**：`src/mcp/http.rs:282-639` 所有 `/api/*` 路由均调用 `check_auth(&req, api_key)`，无遗漏。
2. **SSRF 防护**：数据库直连模式（`import.rs:227`, `:495`, `export.rs` 无 DB 连接）均调用 `net_guard::validate_db_host` 或 `validate_db_conn_str`。
3. **路径遍历防护**：文件导入/迁移验证均调用 `validate_import_path`（canonicalize + `PKS_IMPORT_DIR` 白名单）。
4. **SQL 注入防护（export）**：`export.rs:101` 使用 `quote_ident(table)` 构建 `SELECT * FROM <table>`，正确转义。
5. **条件注入防护**：`validate_condition` 拦截分号/注释/DDL 关键字，覆盖 `copy_engine.rs` 所有 WHERE 条件入口。
6. **限流**：`RateLimiter` 在 `http.rs` 层面对 `/mcp`, `/dsqp`, `/sql` 及部分 `/api/*` 端点限流。

---

## 统计

| 严重度 | 数量 | 说明 |
|--------|------|------|
| 🔴 | 0 | 无直接可远程利用的高危漏洞 |
| 🟠 | 1 | `copy_cancellable`  defense-in-depth 缺失 |
| 🟡 | 4 | 理论/本地/性能问题 |

---

## 修复记录

| 项目 | 修复内容 | 文件 |
|------|---------|------|
| 🟠-1 | `copy_cancellable` 的 `external_table` 增加 `quote_col()` | `src/datafusion/copy_engine.rs:396` |

---

## 100% 源码核验章

**核验日期**：2026-08-07  
**核验人**：ZCode  
**核验方式**：逐项 grep + Read 源码 + 反证尝试

| 编号 | 原结论 | 核验结果 | 备注 |
|------|--------|----------|------|
| 🟠-1 | `copy_cancellable` external_table 未引号包裹 | **已修复** | `copy_engine.rs:348` 已用 `quote_col(external_table)` 包裹；注释 🟠-1 修复对齐 copy_with_progress |
| 🟡-1 | handle_version_rollback 执行存储 SQL 脚本无重验证 | **正确** | `migration_tasks.rs:449` `ctx.sql(&script)` 直接执行；`VersionMeta::db_import` 生成时已 `quote_ident`，但执行时不二次校验 |
| 🟡-2 | handle_import_upload 临时文件 TOCTOU | **正确** | `import.rs:97-106` 文件名由 `timestamp_subsec_nanos` 构成，可预测；`std::fs::write` 前无原子创建 |
| 🟡-3 | SM4 自检 decrypt_ok 未被返回 | **已修复** | `crypto.rs:177` 响应 JSON 含 `"decrypt_roundtrip_ok": decrypt_ok` |
| 🟡-4 | SM2 密钥对每次请求重新生成 | **正确** | `crypto.rs:216` `Sm2KeyPair::generate()` 每次调用；dashboard 自检场景高频调用有 CPU 开销 |

**编译验证**：`cargo check --lib` 零错误（本报告仅审计，未修改代码）。
