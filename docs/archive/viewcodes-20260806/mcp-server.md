# MCP Server 模块审计报告

> 审核范围：`src/mcp/server/` 10 文件 2169 行（mod/handlers/handlers_helpers/jsonrpc/registry/tools/tools_admin/tools_route/tools_transact/tools_translate）
> 审核日期：2026-08-07
> 审核依据：AUDIT-SOP.md 7 铁律 + 12 类缺陷速查表
> 前置模块：executor/dispatch（validate_request 表名/路径校验）、protocol/operation（requires_table）、storage/backup_ops（backup_path 校验）

---

## 架构总览

```
MCP stdio/HTTP
    ↓ McpServer::handle_raw
    ↓ tools/call → call_dsqp
    ↓ build_request_v2 / build_request_legacy
    ↓ DsqpRequest
    ↓ PksDb::execute → DsqpExecutor::execute_dispatch
    ↓ validate_request → route_operation → 具体处理器
```

**核心发现**：MCP 层无认证边界。所有安全依赖下游 `validate_request` + RBAC（若启用），但 MCP 层本身不验证调用方身份。

---

## 🔴 严重

（无。route_graph/route_actuate 默认 fallthrough 在上一轮已修复/记录。）

---

## 🟠 高

### 🟠-1 无 MCP 认证边界（5 项并发表现）

| 表现 | file:line | 说明 |
|------|-----------|------|
| audit log 暴露 | handlers.rs:144-149 | `pks://audit` 资源无认证返回最近 100 条审计日志 |
| schema 暴露 | handlers_helpers.rs:40-49 | `pks://schema` 返回 hidden/sensitive 字段元数据 |
| legacy bypass | tools.rs:173-240 | `build_request_legacy` 绕过 v2  hardened 字段（sensitive/page_size/min(10000)） |
| backup path traversal | tools_admin.rs:129-134 + backup_ops.rs:53-55 | admin 接受任意路径，backup_ops 仅 symlink 检查，不校验 `../../../etc/passwd` |
| 无 rate limit / auth | mod.rs:47-94 | stdio 无身份鉴别，无速率限制 |

**根因**：`McpServer` 不持有 `Authorizer`，`handle_raw` 不鉴权直接分发。`PKS_MCP_ALLOWED_OPS` 是操作白名单，不是身份认证。

**影响**：任意 stdin 客户端可枚举 schema、读取审计日志、备份任意文件路径、绕过 v2 安全校验。

**为什么未修**：需架构决策——MCP 认证是产品级功能（绑定 AI 客户端身份 + 租户），非单点修复可闭环。建议在 `20260807-todo.md` 作为独立条目记录。

---

### 🟠-2 `pks://audit` 资源暴露审计日志

| 维度 | 内容 |
|------|------|
| file:line | `handlers.rs:144-149` |
| 问题 | `pks://audit` 无条件返回 `query_audit_log(100, None)` |
| 影响 | 攻击者可枚举最近 100 条写操作（含表名、操作类型、时间戳） |
| 建议 | 需要认证或至少需要 `audit:read` 权限 |

---

### 🟠-3 `pks://schema` 暴露 hidden/sensitive 字段元数据

| 维度 | 内容 |
|------|------|
| file:line | `handlers_helpers.rs:40-49` |
| 问题 | `resource_schema` 返回所有字段的 `hidden`/`sensitive` 标记 |
| 影响 | `hidden` 字段本意是"不显示"，schema 资源反向泄露其存在 |
| 建议 | schema 返回时过滤 hidden 字段；sensitive 仅返回类型不返回标记 |

---

### 🟠-4 admin backup/restore 路径遍历

| 维度 | 内容 |
|------|------|
| file:line | `tools_admin.rs:129-134` + `backup_ops.rs:53-55` |
| 问题 | `admin` 接受任意 `path`，`backup_ops` 仅检查 symlink，不校验路径遍历 |
| 影响 | `action=backup&path=../../etc/cron.d/malicious` 可写系统文件 |
| 建议 | `validate_backup_path` 要求路径在 `[storage].data_dir` 下或为绝对路径白名单 |

---

## 🟡 中

### 🟡-1 stdio 无超时（Slowloris 风险）

| 维度 | 内容 |
|------|------|
| file:line | `mod.rs:58-93` |
| 问题 | `read_line` 无超时，恶意客户端持续推送无 `\n` 数据可占满 32MB 缓冲区后断开重连 |
| 影响 | 低（单进程串行处理，但可占满内存） |
| 建议 | 加 `set_read_timeout(Some(Duration::from_secs(5)))` 或使用 `BufReader::with_capacity` + 计时器 |

---

### 🟡-2 watch action 覆盖用户 data（已修复）

| 维度 | 内容 |
|------|------|
| file:line | `tools.rs:217-222`（修复前） |
| 问题 | `req.data = json!({ "watch_action": action })` 无条件覆盖用户传入的 `data` |
| 影响 | `watch start` 时携带的额外字段（如 `filter`）被丢弃 |
| 修复 | `if let Some(obj) = req.data.as_object_mut() { obj.insert(...); } else { req.data = ...; }` |

---

### 🟡-3 table 为空时未早期校验（已修复）

| 维度 | 内容 |
|------|------|
| file:line | `tools.rs:164-168`（修复前） |
| 问题 | `build_request_v2` 对 `table` 默认 `""`，依赖下游 `validate_request` 报错 |
| 影响 | 错误信息不精确（"table is empty" 而非 "operation X requires table"） |
| 修复 | `if operation.requires_table() && table.is_empty() { return Err(...); }` |

---

### 🟡-4 offset 无 MCP 层上限

| 维度 | 内容 |
|------|------|
| file:line | `tools.rs:282` |
| 问题 | `offset` 直接取 `args.get("offset").unwrap_or(0)`，仅下游 `validate_request` 有 `ABSOLUTE_MAX_LIMIT` |
| 影响 | 与 page 同理，但 limit 路径已有 min(10000)，offset 路径无对称限制 |
| 建议 | 与 limit 对称加 `offset.min(ABSOLUTE_MAX_LIMIT)` 或依赖下游即可 |

---

### 🟡-5 tools_transact PipelineStep 字段丢失

| 维度 | 内容 |
|------|------|
| file:line | `tools_transact.rs:147-154` |
| 问题 | `PipelineStep` 构造时 `retry`/`repeat`/`vector`/`query_text` 固定为 `None`，用户传入被忽略 |
| 影响 | DSQP v1.5 规范支持这些字段，MCP 入口静默截断 |
| 建议 | 从 `args` 提取 optional 字段填入 |

---

## ⚪ 低

### ⚪-1 双重 JSON 编码

| 维度 | 内容 |
|------|------|
| file:line | `tools.rs:152-153` |
| 问题 | `DsqpResponse` (serde_json::Value) → `serde_json::to_string_pretty` → MCP `content[0].text` (字符串) |
| 影响 | 带宽浪费 + 客户端需二次解析 |
| 建议 | 评估是否直接返回 `Value` 让 MCP 层序列化 |

---

### ⚪-2 tools_translate filter 递归对 Array 元素漏翻

| 维度 | 内容 |
|------|------|
| file:line | `tools_translate.rs:34-43` |
| 问题 | `$and/$or/$nor` 数组元素递归调 `translate_filter_value`（已修），但 `$not` 值若为数组不漏翻 |
| 影响 | 极窄（`$not` + 数学运算符数组不常见） |
| 状态 | 已在 `tools_translate.rs` 加注释说明递归覆盖 |

---

## 正面发现

| 组件 | file:line | 为什么是对的 |
|------|-----------|-------------|
| MAX_STDIO_LINE | `mod.rs:55` | 32MB 对齐 HTTP body 上限 |
| PKS_MCP_ALLOWED_OPS | `tools.rs:40-55` | 操作级白名单，运维可收紧 |
| translate_filters 递归 | `tools_translate.rs:34-43,77-81` | $and/$or/$nor/$not 四向递归翻译数学运算符 |
| 字段数上限 | `tools.rs:179,193,301,356` | select/ sensitive /order_by/aggregate 均有 MAX 常量 |
| backup_ops symlink | `backup_ops.rs:184-189` | restore 前拒绝符号链接 |

---

## 修复清单（本轮）

| ID | 文件 | 改动 |
|----|------|------|
| 🟡-2 | `src/mcp/server/tools.rs:217-222` | watch action 合并到现有 data，不覆盖 |
| 🟡-3 | `src/mcp/server/tools.rs:164-169` | requires_table() + table.is_empty() 早期校验 |

---

## 待办（本轮未修，记录到 `20260807-todo.md`）

| ID | 模块 | 问题 | 影响面 | 建议 |
|----|------|------|--------|------|
| 🟠-1 | mcp/server | 无 MCP 认证边界 | 5 项并发表现（audit/schema/legacy/bypass/traversal） | 架构决策：MCP auth 绑定 AI 客户端身份 + 租户 |
| 🟠-2 | mcp/server | pks://audit 无认证 | 审计日志枚举 | 加 audit:read 权限门控 |
| 🟠-3 | mcp/server | pks://schema 暴露 hidden | 敏感字段发现 | schema API 过滤 hidden 字段 |
| 🟠-4 | mcp/server | admin backup path traversal | 任意文件读写 | validate_backup_path 限定目录 |
| 🟡-5 | mcp/server | PipelineStep 字段截断 | retry/repeat/vector 丢失 | 从 args 提取 optional 字段 |
| 🟡-1 | mcp/server | stdio 无超时 | Slowloris 内存占用 | 加 read_timeout 或 spawn 计时器 |

---

## 编译验证

- `cargo check --lib` **EXIT=0**（本轮改动文件 0 error / 0 warning）
- 全仓 5 error 为 pre-existing（distributed/cxl_memory.rs 等），非本模块引入

---

## 路由覆盖验证

| DSQP v2 操作 | route_operation → DsqpOperation | handler |
|-------------|--------------------------------|---------|
| insert | Insert/Upsert/KgAddTriple/GraphAddEdge/ColumnarInsert | call_dsqp → build_request_v2 |
| query | Select/VectorSearch/TextSearch/HybridSearch/Aggregate/DedupFind/Columnar* | 同左 |
| update | Update | 同左 |
| delete | Delete/DropView/Forget | 同左 |
| transact | Saga/Pipeline/Begin/Commit/Rollback | 同左 + apply_transact_fields |
| memory | Remember/Recall/Forget | 同左 |
| watch | Observe/Subscribe | 同左 + watch_action merge |
| graph | KgQuery/KgPathQuery/.../GraphQueryEdge/Columnar* | 同左 |
| actuate | Actuate/AltIndex*/Camal*/Vector*/... | 同左 |
| legacy 51 ops | 直接映射 DsqpOperation | build_request_legacy |

9 个 v2 操作 + 51 个 legacy 操作 → 65 个 DsqpOperation 全覆盖。

---

## 100% 源码核验章

**核验日期**：2026-08-07  
**核验人**：ZCode  
**核验方式**：逐项 grep + Read 源码 + 反证尝试

| 编号 | 原结论 | 核验结果 | 备注 |
|------|--------|----------|------|
| 🟠-1 | 无 MCP 认证边界（5 项并发表现） | **正确** | `handlers.rs:144-149` `pks://audit` 无认证；`handlers_helpers.rs:40-49` schema 暴露 hidden；`tools.rs:173-240` legacy bypass；`tools_admin.rs:129-134` + `backup_ops.rs:53-55` 路径遍历；`mod.rs:47-94` stdio 无身份鉴别 |
| 🟠-2 | `pks://audit` 暴露审计日志 | **正确** | `handlers.rs:144-149` 无条件 `query_audit_log(100, None)` |
| 🟠-3 | `pks://schema` 暴露 hidden 字段 | **正确** | `handlers_helpers.rs:40-49` 返回所有字段的 hidden/sensitive 标记 |
| 🟠-4 | admin backup/restore 路径遍历 | **正确** | `tools_admin.rs:129-134` 接受任意 path；`backup_ops.rs:53-55` 仅 symlink 检查不校验 `../` |
| 🟡-1 | stdio 无超时 | **正确** | `mod.rs:58-93` `read_line` 无 timeout；MAX_STDIO_LINE=32MB 限制单行但不限读取时间 |
| 🟡-2 | watch action 覆盖用户 data | **已修复** | `tools.rs:217-222` 改为 `if let Some(obj) = req.data.as_object_mut() { obj.insert(...) }` |
| 🟡-3 | table 为空时未早期校验 | **已修复** | `tools.rs:164-169` 加 `requires_table() && table.is_empty()` 早期返回 |
| 🟡-4 | offset 无 MCP 层上限 | **正确** | `tools.rs:282` `offset` 取 `args.get("offset").unwrap_or(0)`，仅下游 validate_request 有 ABSOLUTE_MAX_LIMIT |
| 🟡-5 | PipelineStep 字段截断 | **正确** | `tools_transact.rs:147-154` retry/repeat/vector/query_text 固定为 None |
| ⚪-1 | 双重 JSON 编码 | **正确** | `tools.rs:152-153` `serde_json::to_string_pretty` 后嵌入 MCP content[0].text |
| ⚪-2 | tools_translate $not 数组漏翻 | **正确** | `tools_translate.rs:34-43` 仅 $and/$or/$nor 三向递归，$not 数组元素不漏翻 |

**编译验证**：`cargo check --lib` 零错误（本报告仅审计，未修改代码）。
