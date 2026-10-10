# MCP 模块审核报告  2026-08-06  ZCode  767cde9953e1b5f56f7ac36b67ede8a42e98c811

## 0. 范围与基线
审了什么 / 没审什么 / 代码基线 commit / 核验方式(独立复核人/机制)

- **审了什么**：`src/mcp/` 全部 29 个非测试生产文件（`mod.rs`、`http*.rs` 9 文件、`http_session.rs`、`http_sql.rs`、`http_sse.rs`、`admin/*` 10 文件、`server/*` 10 文件）。
- **没审什么**：所有 `#[cfg(test)]` 模块、`mcp_*_attack_tests.rs` 等测试文件。
- **代码基线 commit**：`767cde9953e1b5f56f7ac36b67ede8a42e98c811`。
- **核验方式**：逐文件精读 + ripgrep 交叉验证调用点 + 反证尝试记录。

## 1. 保留勿动(经典组件)   ← 先写这条,防止重构破坏正确性
| 组件 | file:line | 为什么是对的,不要动 |
|------|-----------|---------------------|
| `translate_filter_value` 递归翻译 | `server/tools_translate.rs:18-96` | 正确处理 `$and/$or/$nor/$not` 嵌套递归 + 数学运算符键翻译 + 数组元素递归，无安全缺陷 |
| `route_operation` 9→65 路由 | `server/tools_route.rs:8-24` | 高层操作到内部 `DsqpOperation` 的映射表是 DSQP v1.5 设计意图 |
| `check_auth` 常量时间比较 | `http_security.rs:82-106` | `subtle::ConstantTimeEq` 防计时侧信道 + Bearer/裸 key 双格式兼容 |
| `serve_http` 启动鉴权 | `http.rs:80-93` | 强制 `PKS_SERVER_API_KEY`，loopback 也不免认证（EPMC-001 修复），`PKS_SERVER_ALLOW_INSECURE` 显式 opt-in |
| `biased;` 关闭优先级 | `http.rs:140-141` | `tokio::select! biased` 保证 shutdown 先于 accept，标准 graceful shutdown 模式 |

## 2. 必须修 (🔴)
对每条:【现象(file:line 代码)】【根因】【验证门已过(贴反证尝试)】【影响面(含是否当前可达)】【修复方向】【工作量】【副作用】

### 🔴-1 `http_sse.rs:29` — SSE session 校验恒失败（空 SessionManager 实例）
【现象】
`build_sse_response` 在 line 29 新建 `SessionManager::new()`，与 `http.rs:72` 创建的生产共享实例完全隔离。
DashMap 是实例级并发 Map，新实例无任何 session，故 `session_mgr.has(session_id)` 恒返回 false。

【根因】
`build_sse_response` 签名未接收共享 `SessionManager` 引用，内部错误地用 `SessionManager::new()` 构造临时实例做校验。

【验证门已过】
- 反证尝试：在 `http_mcp.rs:54` 和 `http_dsqp.rs:55` 中，`extract_or_create_session` 使用的是 `serve_http` 传入的共享 `sessions`（`Arc<SessionManager>`）；grep `SessionManager::new()` 在生产路径仅见 `http.rs:72`（共享）和 `http_sse.rs:29`（本次 bug）。
- 代入真实请求：客户端 `Accept: text/event-stream` → `handle_mcp_post` → `extract_or_create_session` 创建 session_id → `build_sse_response` → 新建空 SessionManager → `has` 返回 false → 401 UNAUTHORIZED。推翻失败 → 保留。

【影响面】
所有 SSE 流式响应路径（`/mcp` GET + `/dsqp` GET 带 `Accept: text/event-stream`）对**所有认证通过的用户**返回 401。
SSE 功能（MCP notification / DSQP watch push）在生产环境完全不可用。

【修复方向】
将共享 `SessionManager` 引用传入 `build_sse_response`，删除 line 29 的 `SessionManager::new()`：
```rust
pub fn build_sse_response(
    body_str: &str,
    is_batch: bool,
    server: &McpServer,
    sessions: &SessionManager,
    session_id: &str,
) -> Result<Response<Full<Bytes>>, hyper::Error>
```
调用点 `http_mcp.rs:101`、`http_dsqp.rs:94` 同步传入 `&sessions`。

【工作量】~20 分钟（改签名 + 3 处调用点 + 编译验证）

【副作用】无

## 3. 应该修 (🟠)
同上格式

### 🟠-1 `admin/import.rs:608` — 后台导入任务静默吞错误
【现象】
`handle_import_execute` 在 line 608 `tokio::spawn` 后台执行导入，line 621 `let _ = result;` 丢弃 `Result`。
若 `MigrationExecutor::execute_copy_with_ctx` 或 `execute_import` 返回 Err，HTTP 客户端已收到 200 + task_id，
但任务实际已失败；前端轮询 `/api/migration/tasks/detail` 可能永远看到 `Running`（取决于 executor 是否自更新状态）。

【根因】
fire-and-forget 模式未记录失败日志，无失败可见性。

【验证门已过】
- 反证尝试：对比 `admin/migration.rs:339-353` 和 `admin/import.rs:1630-1638`，两者均在 Err 时 `tracing::error!` / `tracing::warn!` 记录。
- 反证尝试：grep `let _ = result;` 在 `tokio::spawn` 闭包内，全仓仅此一处（`admin/import.rs:621`）。推翻失败 → 保留。

【影响面】
认证后的管理员发起大文件导入/数据库复制，失败时无任何日志、无状态回滚、前端无法区分"进行中"与"已崩溃"。

【修复方向】
```rust
tokio::spawn(async move {
    let executor = crate::datafusion::MigrationExecutor::new(db);
    let result = if is_db { ... } else { ... };
    if let Err(e) = result {
        tracing::error!(task_id = %task_id_spawn, error = %e, "后台导入任务失败");
    }
});
```

【工作量】~10 分钟

【副作用】无

## 4. 可以修 (🟡) / 暂不动 (⚪)
可简列

| # | 严重度 | file:line | 类别 | 现象 | 建议 |
|---|--------|-----------|------|------|------|
| 🟡-1 | 🟡 | `http.rs:693` | 类别 1 死代码 | `extract_session_id` 定义后全仓零调用方 | 删除或补充单元测试 |
| 🟡-2 | 🟡 | `http.rs:929` | 类别 1 死代码 | 私有 `handle_sse_events` 实现完整（含 `drain_push_events` 逻辑），但路由调用 `http_dsqp::handle_sse_events` | 删除或移入 `http_dsqp` 模块作为 SSE push 实现基础 |
| 🟡-3 | 🟡 | `http.rs:841` | 类别 1 死代码 | `handle_2pc_rpc` 有 `#[cfg(feature = "distributed")]` 实现，但 `handle_mcp_post` / `handle_dsqp_post` 不调用 | 删除或在 JSON-RPC 路由中接线 |
| 🟡-4 | 🟡 | `admin/crypto.rs:119,170` | 类别 9 注释欺骗 | 注释写 "SM4-GCM 加解密自检"，代码实际调用 `encrypt_cbc(&[0u8; 16], pt)`，CBC + 全零 IV | 改注释为 "SM4-CBC 自检" 或将实现升级为 GCM |
| 🟡-5 | 🟡 | `server/tools_route.rs:204` | 路由默认值 | `route_graph` 未知 action 默认路由到 `GraphQueryEdge`；若参数不含 `src`/`dst`，下游报错难以理解 | 增加 `Err` 分支或默认前校验必需字段 |
| 🟡-6 | 🟡 | `admin/export.rs:49` / `admin/import.rs:1101` | 代码重复 | `parse_query_params` 两处完全一致实现 | 提升为 `http_helpers` 公共函数 |

⚪-1: `http_session.rs:54` — `create()` 失败返回空字符串。当前 `has("")` 明确拒绝，调用方拿到空 session_id 后会在 SSE 阶段被拦截，fail-closed 行为可接受。暂不动。

## 5. 系统性观察(上帝视角)
跨单点的结构性问题,如"建好但没接线"清单、"逻辑对物理没兑现"、"fail-open"等

### 5.1 死代码清单（建好但没接线 / 已接线但走旁路）

| 函数 | file:line | 状态 | 说明 |
|------|-----------|------|------|
| `extract_session_id` | `http.rs:693` | 零调用方 | 仅定义，未被任何生产路径调用 |
| `handle_sse_events`（http 模块私有版） | `http.rs:929` | 被旁路 | `handle_sse_events` 路由到 `http_dsqp::handle_sse_events`，私有版含完整 SSE push 实现但永不被执行 |
| `handle_2pc_rpc` | `http.rs:841` | 零调用方 | `#[cfg(feature = "distributed")]` 实现完整，但 `handle_mcp_post` / `handle_dsqp_post` 不调用；当前 2PC 走 `check_leader_redirect` 重定向，不走 JSON-RPC 内嵌 RPC |

### 5.2 后台任务生命周期模式

MCP admin 接口存在 3 处 `tokio::spawn` 后台任务：
- `migration.rs:339` — 迁移执行（有 `tracing::warn` 错误日志）
- `import.rs:608` — 导入执行（**无**错误日志，🟠-1）
- `import.rs:1630` — 任务恢复（有 `tracing::error` 错误日志）

三处均无 in-flight 去重、无取消机制、无失败回调。当前设计为"前端轮询 task_id 查状态"，fire-and-forget 是合理架构选择，但最低要求应记录失败日志（🟠-1）。

### 5.3 SSE 功能模块状态

- `http_sse.rs`：`build_sse_response` 实现完整，但 session 校验恒失败（🔴-1）。
- `http_dsqp.rs:169`：`handle_sse_events` 返回心跳占位，注释明确 "P2" 延期。
- `http.rs:929`：私有完整实现存在但不接线。

结论：SSE push 端到端链路当前不可用。修复 🔴-1 后，仍需补齐 `http_dsqp::handle_sse_events` 的事件推送逻辑。

## 6. 优先级矩阵
按 ROI(必要性 × 工作量) 排序,标注每条的依赖关系(如 A3+A4 必须一起修)

| 编号 | 严重度 | ROI | 工作量 | 依赖 | 建议时间 |
|------|--------|-----|--------|------|----------|
| 🔴-1 | 🔴 | 高（修复后 SSE 功能恢复） | 20 分钟 | 无 | 立即 |
| 🟠-1 | 🟠 | 中（提升可观测性） | 10 分钟 | 无 | 本迭代 |
| 🟡-1~6 | 🟡 | 低（代码质量） | 30~60 分钟 | 无 | 下个迭代 |

## 附:反证尝试记录(强制 — 留白 = 该条作废)
每条 🔴/🟠 结论**必须**填此表,作为 §1.1 第二人复核的依据。仅在脑中"觉得对"不算数,必须写出具体动作(grep 命令+输出 / 代入的真实输入 / 读到的 file:line)。

| 结论编号 | file:line | 反证动作(具体) | 结果 |
|----------|-----------|----------------|------|
| 🔴-1 | `http_sse.rs:29` vs `http.rs:72` | grep `SessionManager::new()` 全生产路径；确认仅 `http.rs:72`（共享）和 `http_sse.rs:29`（本次 bug）；代入真实 SSE 请求追踪 session 创建与校验两处实例 | 推翻失败 → 保留 |
| 🟠-1 | `admin/import.rs:608` vs `migration.rs:339` vs `import.rs:1630` | 对比三处 `tokio::spawn` 闭包的错误处理；grep `let _ = result;` 在 spawn 内全仓 | 推翻失败 → 保留（仅 `import.rs:608` 一处静默丢弃） |

---

## 100% 源码核验章

**核验日期**：2026-08-07  
**核验人**：ZCode  
**核验方式**：逐项 grep + Read 源码 + 反证尝试

| 编号 | 原结论 | 核验结果 | 备注 |
|------|--------|----------|------|
| 🔴-1 | `build_sse_response` 每次新建 SessionManager | **正确** | `http_sse.rs:29` 确认 `SessionManager::new()`；`http.rs:72` 生产共享实例独立；两处实例不共享 session 状态 |
| 🟠-1 | `handle_import_execute` 后台任务静默吞错误 | **正确** | `import.rs:608-621` 确认 `let _ = result;` 丢弃 Result；对比 `migration.rs:339` 有 `tracing::warn!` |

**编译验证**：`cargo check --lib` 零错误（本报告仅审计，未修改代码）。
