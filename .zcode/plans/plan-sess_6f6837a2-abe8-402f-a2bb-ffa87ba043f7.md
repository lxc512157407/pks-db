# Plan 2 收尾开发：4 个 bug 修复 + DB 连接器验证 + 性能面板

Plan 2 (数据导入导出) 功能 ~95% 完成。本次开发：先提交已完成的 dashboard 重构，再修 4 个已确认 bug，然后验证 DB 连接器，最后补性能面板。

---

## Phase 1: 提交当前 dashboard 重构（干净检查点）

工作树里 `DataImport.tsx` 已拆分为 5 个子组件（`DataImportSourceConfig` / `DataImportMappingEditor` / `DataImportProgress` / `DataImportTemplateManager` + 主文件），`tsc --noEmit` 已通过。先 `git add` 这 5 个新文件 + 改后的 `DataImport.tsx`，单独提交一个 commit，作为后续工作的基线。**不**碰其他已修改文件（migration_executor.rs / basic_scan.rs / bug tests 等与 Plan 2 无关）。

---

## Phase 2: 修复 4 个已确认 bug

### Bug A — SSRF 防护接入（最高优先级，Plan 安全表 P0 要求）

现状：`net_guard::is_unsafe_host` 存在且别处已复用，但 DB 连接的 3 个入口点全部绕过：
- `/api/import/preview` db-direct — `import.rs:208` 用 `host` 拼 conn_str
- `/api/import/execute` db-direct — `import.rs:447`
- `/api/foreign/register` — `import.rs:880`，conn_str 来自 `kind` JSON

**方案**（统一收敛到 `net_guard.rs`，符合既有"3 处同源 SSRF 统一收敛至此"模式）：

1. 在 `src/net_guard.rs` 新增两个 `pub fn`：
   - `extract_db_host(conn_str: &str) -> Option<String>` — 从 `postgres://user:pw@host:port/db` 提取裸 host（剥离 scheme + userinfo `@` 前部分 + port）。注意：现有 `extract_host` 不处理 userinfo（`user:pw@host` 有两个冒号，端口剥离分支不触发），所以必须先剥 `@`。
   - `validate_db_host(host: &str) -> PksResult<()>` — 文本层 `is_unsafe_host` 检查 **+** DNS 重绑定防护：`(host, 0u16).to_socket_addrs()` 解析后逐个 `is_ip_unsafe`（复用 `net_guard_core` 已有函数，与 `resolve_and_validate` 同等深度）。

2. 在 `import.rs` 3 个入口点调用：
   - db-direct 两个点：直接 `validate_db_host(&host)?`（host 是独立字段，最干净）。
   - foreign/register：对解析出的 `kind`，若含 conn_str 则 `extract_db_host` 再 `validate_db_host`。
   - 错误返回 `err("数据库主机指向受限内网地址: {host}")` + `StatusCode::BAD_REQUEST`。

3. 加单元测试：`validate_db_host` 拒绝 `127.0.0.1`/`10.0.0.1`/`169.254.169.254`/`localhost`，放行公网 IP；`extract_db_host` 正确处理含 userinfo 的 conn_str。

### Bug B — `/tmp` 硬编码（win32 不可用）

`import.rs:116` `std::path::Path::new("/tmp").join(tmp_name)` → 改为 `std::env::temp_dir().join(tmp_name)`。跨平台，win32 下落到 `%TEMP%`。

### Bug C — `templates/use` 路由名解析 bug

`http.rs:560` 注册为固定路径 `/api/mapping/templates/use`；前端 `api.templateUse(name)` 走 `?name=` query 参数。但 handler `import.rs:1223` 用 `.rsplit('/').next()` 从 path 取名 → 永远得到 `"use"`。

**方案**：handler 改为从 query 参数读 name（复用已有 `parse_query_params`，`import.rs:1007`），与 `templates/load`/`delete` handler 一致（它们也用 query）。

### Bug D — `rows_in_source` 恒为 0

`copy_engine.rs:274` 和 `:484` 两处 `CopyStats { rows_in_source: 0, .. }`。"源行数"统计卡恒显示 0。

**方案**：在 `copy_with_progress` 主复制循环前，对同一 external 表 + condition 跑一次 `SELECT COUNT(*)` 拿源总数（文件导入用 temp 表同样适用），填入返回的 `CopyStats.rows_in_source`。`copy_cancellable` 同样处理。COUNT 查询失败时回退到当前流式累计值（不阻塞主流程）。

### 验证
- `cargo check`（默认）+ `cargo check --features datafusion-integration`（确保带 DB 插件代码也编译）
- `cargo test net_guard`（SSRF 新测试）
- `npx tsc --noEmit`

---

## Phase 3: DB 连接器端到端验证

`register_external_db`（`context.rs:197`）在 `#[cfg(feature = "datafusion-table-providers")]` 下用真实 `PostgresTableProvider`/`MySQLTableProvider`/`SqliteTableProvider`（crate 0.13），但从未跑通。

**步骤**：
1. 探测 docker 可用性。可用 → 起本地 PG + MySQL 容器。
2. 验证 0.13 API 签名（`PostgresTableProvider::new` 等构造函数）与代码调用一致——编译即验证签名，跑通即验证语义。
3. 跑一个最小用例：register PG 外部表 → `SELECT * FROM pg_ext LIMIT 5` → CopyEngine 复制到 PKS → 校验行数。SQLite 用本地文件（无需容器）。
4. 若 docker 不可用：至少完成 SQLite（纯文件，零依赖）端到端 + 编译验证 PG/MySQL 路径 + 在 `tests/` 留一个 `#[ignore]` 的 PG/MySQL 集成测试 + 文档化手动验证步骤。

---

## Phase 4: 性能调优面板（低优先级）

Plan Phase4 列出但未做。新增 dashboard 页 `PerformanceTuning.tsx` + 路由 `/performance` + Sidebar 入口。

**先探测后端已有可配置项**（执行时 grep）：copy 批次大小、并行度、缓冲区。暴露为表单 → POST 到一个配置端点（若后端无持久化配置，则作为会话级默认值注入 import/execute 请求体）。范围限定在前端 UI + 最小后端接线，不过度设计。

---

## 风险与边界
- Phase 2 全部自包含可验证（`cargo check` + `cargo test` + `tsc`），是核心交付。
- Phase 3 依赖 docker；不可用时降级为 SQLite + 编译验证 + 文档。
- Phase 4 低优先；若前 3 阶段超时则单列后续。
- **不碰** Plan 3 §6-9（用户明确"plan3 你不要动了"），**不碰** 与 Plan 2 无关的已修改文件（migration_executor.rs 等）。