# Plan23：文档→实操 全链路验证

> ⚠️ **入口契约已全面过期（2026-08-26 标注，未修订正文）**：Phase 2/3 描述的 CLI/env 契约
> 与当前代码不符——`--mcp` 已改 `--dsqp`（原生 DSQP 行协议，MCP stdio 信封已收割）、
> `--mcp-http` 已改 `--server`、`PKS_MCP_API_KEY/HOST` 已改 `PKS_SERVER_API_KEY/HOST`、
> loopback 免认证已被 EPMC-001 反转（强制 API Key）、resources/prompts 处理器已物理删除。
> 当前正确的验证入口：`pks-db --server 127.0.0.1:3000` + `docs/mcp/quickstart.md`。
> 下方清单从未执行闭合（Phase 9 修正表为空），按原文执行会大面积误报。

> **目标**：按文档从零走到生产可用，每一步都必须走通。走不通就是文档 bug。
>
> **前置**：Windows 10+, Rust 1.75+, Git

---

## Phase 1: 编译验证

**对应文档**：[install.md](../install.md)

| 步骤 | 命令 | 预期结果 |
|------|------|----------|
| 1.1 | `cargo build --release` | 编译成功，生成 `target/release/pks-db.exe` |
| 1.2 | `cargo build --release --features http-server` | 编译成功，支持 HTTP |
| 1.3 | `cargo build --release --no-default-features` | 最小编译成功 |
| 1.4 | `cargo test --lib` | 测试通过 |

**验证 install.md 内容**：
- [ ] Feature 列表与实际 `Cargo.toml` 一致
- [ ] 输出文件名与文档一致（`pks-db.exe` / `pks_db.dll`）
- [ ] `--no-default-features` 确实跳过 GPU

---

## Phase 2: MCP stdio 模式

**对应文档**：[MCP 集成指南](../guides/mcp-integration.md)

| 步骤 | 命令 | 预期结果 |
|------|------|----------|
| 2.1 | `echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}' \| pks-db --mcp` | 返回 initialize 响应，含 serverInfo |

**验证 mcp-integration.md 内容**：
- [ ] `pks-db --mcp` 启动后等待 stdin 输入
- [ ] initialize handshake 成功
- [ ] 响应中包含 `protocolVersion: "2025-11-25"`
- [ ] 响应中包含 `serverInfo`（name, version）
- [ ] tools/list 返回 5 个工具

---

## Phase 3: MCP HTTP 模式

**对应文档**：[MCP 集成指南](../guides/mcp-integration.md)

| 步骤 | 命令 | 预期结果 |
|------|------|----------|
| 3.1 | 启动 `pks-db --mcp-http 127.0.0.1:3000` | 服务启动，监听 3000 端口 |
| 3.2 | `curl http://127.0.0.1:3000/health` | 返回 `{"status":"ok","server":"pks-db-mcp"}` |
| 3.3 | `curl -X POST http://127.0.0.1:3000/dsqp -H "Content-Type: application/json" -d '{"jsonrpc":"2.0","id":1,"method":"initialize",...}'` | 初始化成功 |

**验证 mcp-integration.md 内容**：
- [ ] `/health` 端点存在且正确
- [ ] `/mcp` POST 接受 JSON-RPC
- [ ] loopback 不需要 API Key
- [ ] `--mcp-http=0.0.0.0:8080` 需要 API Key
- [ ] `PKS_MCP_API_KEY` 环境变量生效
- [ ] `PKS_MCP_HOST` 环境变量生效

---

## Phase 4: DSQP 操作验证

**对应文档**：[DSQP API 参考](../reference/api.md)

| 步骤 | 操作 | 预期结果 |
|------|------|----------|
| 4.1 | `create_table` — 建 users 表（id/name/age/score） | 表创建成功 |
| 4.2 | `insert` — 插入 5 条数据 | 返回 total: 5 |
| 4.3 | `query` — 条件查询 age > 20 | 返回匹配行 |
| 4.4 | `query` — 分页（page_size: 2, page: 2） | 返回第 2 页数据 |
| 4.5 | `query` — 排序（order_by age desc） | 按年龄降序 |
| 4.6 | `update` — 更新指定行 | 返回 total: 1 |
| 4.7 | `delete` — 删除指定行 | 返回 total: 1 |
| 4.8 | `insert` — upsert 模式 | 主键冲突时覆盖 |
| 4.9 | `insert` — 带 TTL | 验证自动过期 |
| 4.10 | `aggregate` — sum/avg/count/min/max | 聚合结果正确 |

**验证 API 参考内容**：
- [ ] 过滤运算符 `>` `>=` `<` `<=` `=` `!=` `in` `like` 全部生效
- [ ] `and` / `or` / `not` 逻辑组合生效
- [ ] 原子运算 `$add` `$sub` `$mul` `$div` `$set` 全部生效
- [ ] 错误代码与文档一致（TABLE_NOT_FOUND 等）

---

## Phase 5: MCP 工具验证

**对应文档**：[MCP 集成指南 § MCP 工具](../guides/mcp-integration.md)

| 步骤 | MCP 工具 | 预期结果 |
|------|----------|----------|
| 5.1 | `tools/list` | 返回 5 个工具（dsqp_execute, create_table, list_tables, get_stats, admin） |
| 5.2 | `tools/call` → `dsqp_execute` | 执行 DSQP 并返回结果 |
| 5.3 | `tools/call` → `create_table` | 建表成功 |
| 5.4 | `tools/call` → `list_tables` | 返回表列表和 schema |
| 5.5 | `tools/call` → `get_stats` | 返回缓存命中率等统计 |
| 5.6 | `tools/call` → `admin` (backup) | 备份成功 |
| 5.7 | `tools/call` → `admin` (restore) | 恢复成功 |

**验证工具内容**：
- [ ] 5 个工具名与文档一致
- [ ] 每个工具的 inputSchema 与文档描述一致
- [ ] `dsqp_execute` 的 operation 路由覆盖全部 9 种操作
- [ ] resources/list 返回 3 个资源
- [ ] prompts/list 返回 2 个 prompt

---

## Phase 6: SDK 验证

**对应文档**：[Rust API](../guides/rust-api.md) / [Python SDK](../guides/python-sdk.md)

### Rust API
| 步骤 | 验证点 | 预期 |
|------|--------|------|
| 6.1 | `cargo doc --open` 生成文档 | 有 rustdoc，API 可见 |
| 6.2 | 示例代码编译通过 | 代码与文档一致 |

### Python SDK
| 步骤 | 验证点 | 预期 |
|------|--------|------|
| 6.3 | `from pksdb import PksDb` 导入成功 | ctypes 加载 dll |
| 6.4 | `db = PksDb()` 初始化 | 内存数据库就绪 |
| 6.5 | `db.create_table(...)` | 建表成功 |
| 6.6 | `db.execute(...)` | CRUD 正常 |

---

## Phase 7: 框架集成验证

**对应文档**：[框架集成指南](../guides/integrations.md)

| 步骤 | 框架 | 预期 |
|------|------|------|
| 7.1 | LangChain `langchain-mcp-adapters` 加载 PKS-DB 工具 | tools 列表正确 |
| 7.2 | LangChain Agent + PKS-DB tool 执行对话 | 自然语言转 DSQP |
| 7.3 | 自建 `requests` 客户端调用 `/mcp` | CRUD 正常 |

**注**：框架集成需要额外 Python 依赖，至少完成 LangChain 验证。

---

## Phase 8: 教程全流程走通

**对应文档**：[渐进式教程](../tutorial/index.md)

按教程 11 步逐步执行：

| 步骤 | 教程步骤 | 验证点 |
|------|----------|--------|
| 8.1 | Hello, PKS-DB | 数据库创建成功 |
| 8.2 | 创建 documents 表 | Schema 正确 |
| 8.3 | 插入 5 篇文章 | 数据写入 |
| 8.4 | 条件查询 + 分页 | 结果正确 |
| 8.5 | 更新 + 删除 | 操作生效 |
| 8.6 | 向量检索 | 语义搜索返回相关内容 |
| 8.7 | 全文检索 + 混合检索 | BM25 + RRF 融合 |
| 8.8 | Agent 记忆 (remember/recall/forget) | 记忆功能正常 |
| 8.9 | 事务操作 | 原子性保证 |
| 8.10 | 综合编排 | 多步骤自动编排 |

**教程文档验证**：
- [ ] 每个步骤的对话内容能触发正确的 MCP 工具调用
- [ ] 对话示例中的 DSQP 结构与 API 参考一致
- [ ] 没有教程中提到的功能在实际代码中不存在

---

## Phase 9: 文档修正

根据 Phase 1-8 的实测结果，汇总需要修正的文档问题：

| 文档 | 问题 | 严重程度 | 修复 |
|------|------|----------|------|
| （待实测） | | | |

---

## 通过标准

- [ ] Phase 1-3 全部通过（编译 + MCP 启动 = 基础可用）
- [ ] Phase 4 中 4.1-4.7 全部通过（CRUD = 核心可用）
- [ ] Phase 5 中 5.1-5.3 全部通过（MCP 工具 = 协议正确）
- [ ] Phase 6 中至少 Python SDK 通过
- [ ] Phase 8 中 10 个步骤全部通过（教程 = 新手可用）

---

## 走通之后的动作

1. 修正所有 Phase 9 中记录的文档问题
2. 确认 `pks-db --mcp` 可以在 Trae 等编辑器中实际使用
3. 更新 `install.md` 中任何与实测不一致的步骤
4. 补充每个 Phase 中发现的缺失环境依赖到 FAQ
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-graph/src/storage/auto_embed/plugin_adapter.rs:3`
  - `crates/pks-datafusion/src/router/knn_bridge_probe_tests.rs:3`
  - `crates/pks-executor/src/dsqp_vector_e2e_tests.rs:3`
- **登记册 note**：母文档;子项(embedding等)已落;残手动验证存档
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

