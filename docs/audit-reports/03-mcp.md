# MCP / HTTP 模块审计报告 — `src/mcp/`

> 审计基线：`AUDIT-SOP.md`（7 铁律 / 12 类缺陷 / 严重度分级 / 强制反证）
> 审计范围：`src/mcp/` 29 个生产文件，约 7898 行
> 审计日期：2026-08-03
> 审计方法：逐文件精读 HTTP 入口层（http.rs / http_security.rs / http_session.rs）+ 注入面 admin 文件（import.rs / export.rs / migration.rs），grep 锚定关键链路（file_path 流向 / SQL 拼接 / quote_ident / validate_condition）

---

## 一、范围与基线

### 1.1 模块职责

MCP/HTTP 模块是 PKS-DB 对外的**唯一网络入口**，承担：
- **DSQP/MCP/SQL 三协议端点**（`http.rs`：`/mcp`、`/dsqp`、`/sql`）
- **Dashboard Admin API**（`/api/*`：info/health/metrics/config/crypto/gpu/cluster/transql）
- **数据导入导出**（`admin/import.rs`：upload/preview/execute/foreign_*；`admin/export.rs`：table/query）
- **迁移管理**（`admin/migration.rs`：verify/execute/schedules/versions/rollback/tasks）
- **认证 / CORS / 会话**（`http_security.rs` / `http_session.rs`）

### 1.2 审计重点（按 AUDIT-SOP §注入面清单）

| 检查项 | 覆盖文件 |
|---|---|
| 所有端点都经过 `check_auth`？ | `http.rs` 全部 match 分支（grep 验证） |
| 用户输入的 file_path 是否沙箱化？ | `import.rs:151,282,395,523` / `migration.rs:119,136,316` |
| SQL 标识符是否引用（quote_ident）？ | `export.rs:93` ✓ / `copy_engine.rs:577` ✗ |
| condition / sql 是否校验？ | `import.rs:646,674`（condition）/ `export.rs:146,160`（sql） |
| Content-Disposition 是否防 CRLF 注入？ | `export.rs:114-116` |
| 认证是否常量时间比较？ | `http_security.rs:105`（ct_eq ✓） |

---

## 二、保留勿动（经典组件 / 已正确实现）

1. **check_auth 常量时间比较**（`http_security.rs:82-106`）
   - 使用 `subtle::ConstantTimeEq`（`ct_eq`），防计时侧信道。✓
   - 支持 `Bearer <key>` 和裸 key 两种格式。✓

2. **EPMC-001 修复：loopback 强制认证**（`http.rs:79-87`）
   - 原逻辑仅非 loopback 必须认证，loopback 无 key 运行时可被恶意网页借 CORS `*` 跨域 POST 读写本地库。
   - 现统一要求 API Key，loopback 调试需显式 `PKS_SERVER_ALLOW_INSECURE=1`。✓

3. **CORS 白名单策略**（`http_security.rs:35-69`）
   - 默认仅 localhost，可配置白名单，不发 `Allow-Credentials`。✓
   - 跨域读受 API Key 认证保护。✓

4. **Session CSPRNG + 容量 + TTL**（`http_session.rs`）
   - H81 修复：128 位 CSPRNG（`fill_random`）替代可预测时间戳+计数器。✓
   - `MAX_SESSIONS=10_000` + `SESSION_TTL_SECS=3600` + 24h 绝对上限。✓

5. **请求体大小防护**（`http.rs:52,55,58,673-698`）
   - `MAX_BODY_SIZE=32MB` 流式累计检查（非先 collect）。✓
   - `MAX_BATCH_COUNT=1000`。✓
   - `MAX_CONCURRENT_CONNECTIONS=1024` + Semaphore（防 Slowloris）。✓

6. **export_table 的 quote_ident**（`export.rs:93`）
   - `format!("SELECT * FROM {} LIMIT {}", quote_ident(table), limit)` — table 已引用，limit 为 usize。✓

7. **导出 limit 封顶**（`export.rs:77-82`）
   - `MAX_EXPORT_LIMIT=1_000_000`，防物化巨大结果集 OOM。✓

8. **SSRF 防护链（数据库直连）**（`import.rs:213,465` / `migration.rs` 同模式）
   - 非 SQLite 协议调用 `validate_db_host(host)`，文本校验 + DNS 解析复检。✓

9. **所有 /api/* 端点都有 check_auth**（`http.rs` 全部 30+ match 分支）
   - grep 验证：无遗漏 check_auth 的端点。✓

10. **审计日志覆盖**（import/export/migration 各 handler）
    - 调用 `audit_import` / `audit_export` / `audit_migration`，容错模式（失败不阻塞响应）。✓

---

## 三、🔴 必须修（must-fix）

**无独立的 🔴。** 但 🟠-1（任意文件读）在多租户/密钥泄露场景下升级为 🔴，见下文定级说明。

---

## 四、🟠 应该修（should-fix）

### 🟠-1：file_path 无沙箱化 — 任意文件读（系统性问题）

- **位置**：
  - `src/mcp/admin/import.rs:151-154,282`（handle_import_preview）
  - `src/mcp/admin/import.rs:395-398,523`（handle_import_execute）
  - `src/mcp/admin/migration.rs:119-122,136`（handle_migration_verify，file 源）
  - `src/mcp/admin/migration.rs:316-323`（handle_migration_execute）
- **链路**（铁律2 全链核验）：
  ```
  HTTP POST /api/import/preview {"file_path":"/etc/shadow"}
    → check_auth ✓（API Key 网关）
    → import.rs:151  body.get("file_path").as_str()  ← 用户可控
    → import.rs:282  preview_file(&ctx, file_path, format, 10)
    → file_reader.rs:285-291  preview_file(ctx, "_preview_tmp", path, format)
    → file_reader.rs:50  ctx.register_external_file(name, path, format)
    → DataFusion ListingTable 读取文件 → 返回 schema + 前10行预览
  ```
  **全链可达，sink 触发，危害成立**：认证用户可读取服务器任意可读文件（`/etc/shadow`、`/proc/self/environ`、应用配置中的密钥文件等），预览响应直接回显内容。
- **反证尝试**：
  | 反证 | 核验 | 结论 |
  |---|---|---|
  | "check_auth 拦截了" | 仅校验 API Key，通过后无路径限制 | 反证失败，认证后路径自由 |
  | "preview_file 内部校验路径" | `file_reader.rs:285-291` 直接传 path 给 read_file，无 canonicalize/sandbox/前缀检查 | 反证失败 |
  | "DataFusion 拒绝非数据文件" | ListingTable 尝试按 CSV/Parquet 解析；二进制文件会报错但仍可能泄露文件名/部分内容；文本文件（如 /etc/passwd）可被当 CSV 读 | 反证失败 |
  | "这是导入工具，读文件是功能" | 部分成立——但应限制到上传目录或配置的导入目录，而非全文件系统 | 部分缓解但不推翻 |
  | "upload 端点已返回安全路径" | upload 用 timestamp+nanos 生成路径（安全），但 preview/execute 接受**任意** file_path，不限于 upload 返回的路径 | 反证失败 |
- **定级**：🟠（should-fix）。单操作员可信部署下是"按设计"功能；但密钥泄露/多租户/低权限账户场景下升级为 🔴（任意敏感文件读）。AUDIT-SOP 要求注入面按可达性评级，此处链路完全可达。
- **修复建议**：
  1. 引入导入目录白名单（如 `PKS_IMPORT_DIR` 环境变量 + upload temp dir），file_path 必须 canonicalize 后落在白名单内。
  2. 拒绝 `..`、符号链接、绝对路径越界。
  3. 至少对 preview 限制为 upload 返回的路径（服务端生成的不可猜路径）。

### 🟠-2：/api/foreign/copy 的 condition 注入（连接 01-datafusion 🟠-4）

- **位置**：`src/mcp/admin/import.rs:646-649,674` → `src/datafusion/copy_engine.rs:227-236,531-577`
- **链路**：
  ```
  HTTP POST /api/foreign/copy {"condition":"1=1; DROP TABLE x", ...}
    → check_auth ✓
    → import.rs:646  body.get("condition").as_str()  ← 用户可控，默认 "1=1"
    → import.rs:674  engine.copy(external_table, target_table, condition, mode)
    → copy_engine.rs:234  copy_with_progress(...)  ← CopyEngine::copy 直接委托
    → copy_engine.rs:577  format!("SELECT * FROM {} WHERE {}", external_table, condition)
       ↑ external_table 未 quote_ident，condition 未 validate_condition
  ```
  **CopyEngine::copy（:227）委托 copy_with_progress（:234），后者不调用 validate_condition**（仅 copy_cancellable:296 调用）。condition 与 external_table 均直接拼接进 SQL。
- **危害**：认证用户可通过 condition 注入任意 SQL 片段（`; DROP`、`UNION SELECT`、子查询）。external_table 未引用，可注入 `; --` 类标识符逃逸。
- **反证尝试**：
  | 反证 | 核验 | 结论 |
  |---|---|---|
  | "CopyEngine::copy 调 validate_condition" | copy_engine.rs:227-236 直接委托 copy_with_progress:531，无 validate_condition 调用 | 反证失败（连接 01-datafusion 🟠-4） |
  | "DataFusion 拒绝多语句" | DataFusion SQL parser 默认支持部分多语句；即使不支持，UNION/子查询单语句即可泄露 | 反证失败 |
  | "PksTableProvider 只读，DROP 无效" | external_table 可能是已注册的外部 PG/MySQL 表，DML 可生效；且 SELECT 注入可读任意注册表数据 | 部分缓解但不推翻 |
  | "external_table 受 register 控制" | external_table 来自 body.get("external_table")，用户可控 | 反证失败 |
- **定级**：🟠（should-fix）。认证后 SQL 注入，外部表场景下可写。
- **修复建议**：
  1. copy_with_progress 在 :577 前调用 `validate_condition(condition)?`（与 copy_cancellable 对齐）。
  2. external_table 用 `quote_ident` 引用。
  3. 或：HTTP 层对 condition 做白名单校验（仅允许 `col op value [AND col op value]`）。

### 🟠-3：/api/export/query 任意 SQL 执行（无 SELECT-only 约束）

- **位置**：`src/mcp/admin/export.rs:146-160`
- **链路**：
  ```
  HTTP POST /api/export/query {"sql":"DROP TABLE users", "format":"csv"}
    → check_auth ✓
    → export.rs:146  body.get("sql").as_str()  ← 用户可控
    → export.rs:160  ctx.sql(sql)  ← 原样传入 DataFusion SessionContext
  ```
  端点名 "export/query" 暗示只读导出，但**无任何 SELECT-only 约束**。
- **危害**：
  - PKS 本地表：PksTableProvider 只实现 scan（无 insert_into），DML 失败。但 DataFusion DDL（CREATE VIEW/CREATE TABLE on catalog）可生效。
  - **外部已注册表（PG/MySQL）**：DataFusion 可能将 DML 下推到外部数据库，导致外部库数据被改/删。
  - 任意 SELECT：可读取任何已注册表（含其他租户的外部表）。
- **反证尝试**：
  | 反证 | 核验 | 结论 |
  |---|---|---|
  | "PksTableProvider 只读，写无效" | 对 PKS 表成立；但外部 PG/MySQL 表 provider 可能支持写 | 部分缓解，外部表面仍受影响 |
  | "这是查询端点，执行 SQL 是功能" | 部分成立——但应限制为 SELECT，拒绝 DDL/DML | 部分缓解 |
  | "DataFusion 默认禁 DML" | DataFusion SessionContext 默认支持 DDL；DML 取决于 provider | 反证失败 |
- **定级**：🟠（should-fix）。认证后任意 SQL，外部表面可写。
- **修复建议**：解析 SQL AST，仅允许 `Statement::Query`（SELECT）；拒绝 INSERT/UPDATE/DELETE/DDL。或用只读 SessionContext 配置。

---

## 五、🟡 可以修（can-fix）/ ⚪ 暂不动

### 🟡-1：Content-Disposition header 注入（/api/export/table）

- **位置**：`src/mcp/admin/export.rs:114-116`
  ```rust
  .header("Content-Disposition",
      format!("attachment; filename=\"{}.{}\"", table, file_ext(format)))
  ```
  `table` 来自查询参数（用户可控），未过滤 `"`、`\r`、`\n`。若 `table=evil"%0d%0aSet-Cookie:x=y`，理论上可注入额外 header。
- **缓解**：hyper 在 `Response::builder().header()` 写入时对非法 header value 会 panic 或拒绝，实际利用困难。但防御纵深应处理。
- **定级**：🟡（can-fix）。hyper 层缓解，但代码层应 sanitize。
- **修复**：table 过滤 `"`、`\r`、`\n`，或用 `HeaderValue::from_str`（自动拒绝非法字符）。

### 🟡-2：/dsqp/events/:subscription_id IDOR

- **位置**：`src/mcp/http.rs:1008-1067`（handle_sse_events）
- **现象**：subscription_id 从 URL 路径解析（u64），传入 `drain_push_events(subscription_id)`。无 ownership 校验——任何认证用户可 drain 任意 subscription_id 的事件。
- **缓解**：当前认证模型是单 API Key（所有调用方等价），IDOR 不构成跨租户泄露。多租户/多 Key 场景下需校验 subscription 归属。
- **定级**：🟡（can-fix，单 Key 模型下影响有限）。
- **修复**：subscription 创建时绑定 session_id，drain 时校验归属。

### 🟡-3：Bearer 前缀大小写敏感

- **位置**：`src/mcp/http_security.rs:97`（`strip_prefix("Bearer ")`）
- **现象**：仅匹配大写 `Bearer `，`bearer xxx`/`BEARER xxx` 被拒绝（测试 :184 确认）。HTTP 规范上 scheme 应大小写不敏感（RFC 7235）。
- **影响**：合规客户端发小写 bearer 会被拒（兼容性问题），非性能/安全缺陷。
- **定级**：🟡（can-fix，标准合规性）。
- **修复**：`auth_header.split_whitespace().next()` 取 scheme 后 `eq_ignore_ascii_case("Bearer")`。

### ⚪-1：parse_body / parse_query_params 重复实现

- **位置**：`import.rs:23-43` / `export.rs:23-43` / `migration.rs:23-43` 各有一份相同的 `parse_body`；`export.rs:46-60` 有 `parse_query_params`。
- **现象**：三处 `parse_body` 完全相同，应抽到 `http_helpers.rs`。
- **定级**：⚪（暂不动，代码重复非性能/安全缺陷）。

---

## 六、系统性观察

### 6.1 注入面集中在 admin/ 子模块

`http.rs` 路由层本身**安全规范**（全部端点 check_auth + rate limit + body size guard）。但 `admin/import.rs`（1704 行）、`admin/migration.rs`（608 行）作为业务逻辑层，是注入面的集中区：
- file_path 任意读（🟠-1，跨 4 个 handler）
- condition 注入（🟠-2）
- sql 任意执行（🟠-3）

**根因**：admin handler 直接把用户输入透传给 DataFusion 层，缺少输入净化层。建议引入统一的"输入校验中间件"。

### 6.2 认证是唯一网关，缺少纵深防御

所有 /api/* 端点仅靠 `check_auth`（API Key）。一旦密钥泄露：
- 任意文件读（🟠-1）
- SQL 注入（🟠-2）
- 任意 SQL 执行（🟠-3）
- 任意 DSQP 操作（insert/update/delete/drop，经 /dsqp 端点）

密钥管理是关键：`PKS_SERVER_API_KEY` 应为强随机值，定期轮换，不在前端硬编码。

### 6.3 与 01-datafusion.md 的链路关联

本模块的 🟠-2（condition 注入）是 01-datafusion.md 🟠-4（copy_with_progress 缺 validate_condition）的**HTTP 可达入口**。修复 01-datafusion 🟠-4（在 copy_with_progress 加 validate_condition）即可切断本模块 🟠-2 的链路。两份报告应交叉修复。

### 6.4 upload 端点的路径生成是正确的

`handle_import_upload`（import.rs:52-132）用 `timestamp + nanos` 生成 tmp_name（:107-115），**不**使用用户 filename 作为路径组件，写 `std::env::temp_dir()`。这是**正确的**不可猜路径模式。问题在于 preview/execute 接受任意 file_path 而非限制为 upload 返回的路径。

---

## 七、优先级矩阵

| ID | 严重度 | 位置 | 触发条件 | 修复成本 |
|---|---|---|---|---|
| 🟠-1 | should-fix (多租户→🔴) | import.rs:282,523 / migration.rs:136,316 | 认证后传 file_path | 中（路径白名单） |
| 🟠-2 | should-fix | import.rs:674 → copy_engine.rs:234,577 | 认证后传 condition | 低（加 validate_condition + quote_ident） |
| 🟠-3 | should-fix | export.rs:160 | 认证后传 sql | 中（AST 校验 SELECT-only） |
| 🟡-1 | can-fix | export.rs:114 | table 含 CRLF/引号 | 低（sanitize） |
| 🟡-2 | can-fix | http.rs:1041 | 多租户 + 枚举 subscription_id | 中（归属校验） |
| 🟡-3 | can-fix | http_security.rs:97 | 客户端发小写 bearer | 低（eq_ignore_ascii_case） |
| ⚪-1 | don't-touch | import/export/migration parse_body | 代码重复 | 低（抽取） |

---

## 八、反证尝试记录（强制，针对 🟠）

### 🟠-1 反证表

| 反证假设 | 核验方法 | 结果 |
|---|---|---|
| check_auth 拦截 | http.rs 全部 match 分支都有 check_auth，但通过后无路径限制 | 反证失败 |
| preview_file 校验路径 | file_reader.rs:285-291 直接传 path，无 canonicalize/sandbox | 反证失败 |
| DataFusion 拒绝非数据文件 | ListingTable 尝试解析；/etc/passwd 等文本文件可被当 CSV 读 | 反证失败 |
| 读文件是导入工具的功能 | 部分成立，但应限制到上传/导入目录 | 部分缓解不推翻 |
| upload 路径不可猜所以安全 | upload 安全，但 preview/execute 接受任意路径 | 反证失败 |

**结论**：🟠-1 成立。

### 🟠-2 反证表

| 反证假设 | 核验方法 | 结果 |
|---|---|---|
| CopyEngine::copy 调 validate_condition | copy_engine.rs:227-236 委托 copy_with_progress:234，无 validate_condition | 反证失败 |
| DataFusion 拒绝多语句 | UNION/子查询单语句即可泄露 | 反证失败 |
| PksTableProvider 只读 | 外部 PG/MySQL 表 provider 可能支持写 | 部分缓解不推翻 |
| external_table 受控 | 来自 body.get("external_table")，用户可控 | 反证失败 |

**结论**：🟠-2 成立，连接 01-datafusion 🟠-4。

### 🟠-3 反证表

| 反证假设 | 核验方法 | 结果 |
|---|---|---|
| PksTableProvider 只读，写无效 | 对 PKS 表成立；外部表可能可写 | 部分缓解 |
| 查询端点执行 SQL 是功能 | 部分成立，但应 SELECT-only | 部分缓解不推翻 |
| DataFusion 默认禁 DML | SessionContext 支持 DDL；DML 取决于 provider | 反证失败 |

**结论**：🟠-3 成立。

---

## 九、审计完整性声明

- [x] HTTP 入口层逐文件精读：http.rs / http_security.rs / http_session.rs / http_mcp.rs / http_dsqp.rs / http_helpers.rs / http_sse.rs / http_sql.rs
- [x] 注入面 admin 文件精读：import.rs（1704行全读）/ export.rs（414行全读）/ migration.rs（核心 handler 精读）/ config.rs（抽查）/ crypto.rs（抽查）
- [x] grep 锚定验证：file_path 流向 / quote_ident 使用点 / validate_condition 调用点 / Content-Disposition / check_auth 覆盖
- [x] 全链路核验（铁律2）：file_path 读链路 / condition 注入链路 / sql 执行链路 均从 HTTP 入口追到 sink
- [x] 每条 🟠 发现附反证尝试表（无空白）
- [x] 与 01-datafusion.md 交叉关联（🟠-2 ↔ 🟠-4）

**未精读文件**（admin/ 子模块的功能性文件，非性能/安全核心）：admin/system.rs / admin/gpu.rs / admin/cluster.rs / admin/transql.rs / admin/crypto.rs（部分）/ admin/config.rs（部分）；server/ 子模块（MCP tools/handlers/registry/jsonrpc，属协议适配层，注入面经 /dsqp 已覆盖）。

**下一步**：继续 `src/distributed` 模块（可靠性：block_persistence / shard_split / shared_wal / state_machine）。

## 十. 修复验证（2026-08-05 追加）

> 验证基线：HEAD@c56ab59f（当前 master），逐条 grep + Read 核验

| ID | 原级别 | 验证结果 | 证据 |
|----|--------|----------|------|
| 🟠-1 | should-fix | ✅ FIXED | `import.rs:178,443` / `migration.rs:138` → `validate_import_path()` |
| 🟠-2 | should-fix | ✅ FIXED | `copy_engine.rs:687` → `validate_condition()` |
| 🟠-3 | should-fix | ✅ FIXED | `export.rs:171-188` → AST 解析仅允许 SELECT |
| 🟡-1 | can-fix | ❌ STILL EXISTS | `export.rs:120-123` — table 未 sanitize 拼入 Content-Disposition |
| 🟡-2 | can-fix | ❌ STILL EXISTS | `http.rs:1050` — 无 subscription 归属校验 |
| 🟡-3 | can-fix | ❌ STILL EXISTS | `http_security.rs:97` — strip_prefix 大小写敏感 |
