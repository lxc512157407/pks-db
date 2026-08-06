# main 模块审核报告  2026-08-06  审核者: human  基线 commit: master

## 0. 范围与基线
- **审了**：`src/main.rs`（399 行）— CLI 入口、MCP stdio、HTTP server、compute node、demo 五种模式
- **没审**：`src/bin/` 下其他二进制（bench 等），属非核心入口
- **基线**：master @ 2a0f4de6
- **核验方式**：逐行精读 + grep 交叉验证 `serve_http` / `start_background_tasks` / `start_raft_server` 调用点

## 1. 保留勿动

| 组件 | file:line | 为什么是对的,不要动 |
|------|-----------|---------------------|
| A-81 S-1 错误处理 | `main.rs:37,69,161,237` 等 12 处 | 全部 `unwrap_or_else` + `process::exit(1)` 替代 `expect`；进程级 CLI 工具退出是正确语义，不适用 lock_or_recover |

## 2. 必须修（🔴）

**无。**

## 3. 应该修（🟠）

### 🟠-1 — demo 模式硬编码表名与字段，无 SQL 注入风险但暴露内部DSQP构造

**位置**：`main.rs:336-364` `create_demo_table` + `insert_demo_data`

```rust
db.create_table(EntityDef {
    table_name: "users".into(),
    ...
});
let req = DsqpRequest {
    operation: DsqpOperation::Insert,
    table: "users".into(),
    data: json!({...}),
    ..
};
```

**缺陷**：表名和字段全硬编码，无外部输入，DSQP 构造无注入面。但 demo 模式**不校验 `PksDb::execute` 返回值**（仅 `unwrap_or_else` exit），若 demo 数据冲突（如重复运行）直接 panic 退出。

| 反证 | 结论 |
|------|------|
| demo 是单次运行 | 反复运行 `cargo run` 会触发"表已存在"错误 → 直接 exit(1)，用户体验差 |
| 生产不受影响 | demo 模式仅 `args` 不含 `--dsqp`/`--server` 时触发，生产部署不跑 demo |

**修复方向**：`create_demo_table` 前调 `db.drop_table("users")` 静默忽略错误；或 `INSERT` 用 upsert 语义。

### 🟠-2 — compute node 模式 `build_default_shard_map(4, ...)` 硬编码分片数

**位置**：`main.rs:141,156`

```rust
let shard_map = build_default_shard_map(4, &shard_nodes, runtime_cluster.replication.node_count);
```

**缺陷**：分片数 `4` 硬编码，与 `[cluster].nodes` 节点数无关。若集群扩缩容，shard map 不匹配。

| 反证 | 结论 |
|------|------|
| `ShardRouter::new` 会 rebalance | `ShardConfig::default()` 不自动 rebalance；shard map 是静态构建后的快照 |
| 配置里有 shard_count | `ClusterConfig` 无 shard_count 字段（grep 确认） |

**修复方向**：从 `pks.toml [cluster]` 读取 `shard_count` 或默认 `nodes.len()`。

## 4. 可以修（🟡）/ 暂不动（⚪）

| ID | 位置 | 说明 |
|----|------|------|
| 🟡-1 | `main.rs:68,221` | `addr_str.parse().unwrap_or_else` → 无效地址 exit(1)，正确但应提前校验（在 bind 前） |
| 🟡-2 | `main.rs:177,252` | `tokio::runtime::Runtime::new()` 在多线程 runtime 可用时仍 Builder::new_current_thread？未指定线程数，依赖默认值 |
| 🟡-3 | `main.rs:36,316` | MCP/demo 模式 `PksDb::open_memory()` 失败 exit(1)，内存分配失败在现代系统极罕见，但 error 消息正确 |

## 5. 系统性观察

- CLI 入口**无权限校验**（无 auth 门禁），这是正确的——入口层不应做业务逻辑鉴权，由 `dispatch_guard` 在 executor 层处理。
- 三种运行模式（MCP/HTTP/compute）**共享 `serve_http`**，是统一入口的优点。
- `--server` 地址解析 `parse_http_addr`（:287-295）支持 `--server=addr` 和 `--server addr` 两种形式，无 shell injection 风险（纯字符串 split）。

## 6. 优先级矩阵

| # | 严重度 | 问题 | 工作量 | ROI |
|---|--------|------|--------|-----|
| 🟠-1 | 🟠 | demo 表冲突直接 exit | 2 行 | 低（仅影响开发体验） |
| 🟠-2 | 🟠 | shard map 硬编码 4 | 5 行 | 中（影响分布式弹性） |

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作(具体) | 结果 |
|----------|-----------|----------------|------|
| 🟠-1 | `main.rs:336-364` | 运行 `cargo run` 两次，第二次 `create_table("users")` 返回 Err → exit(1) | 推翻失败 → 保留 |
| 🟠-2 | `main.rs:141` | grep `shard_count` / `ClusterConfig` 字段 → 无 shard_count；`build_default_shard_map` 第一个参数无默认值 | 推翻失败 → 保留 |
