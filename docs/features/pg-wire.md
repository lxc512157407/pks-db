# PG Wire 只读兼容（PostgreSQL 协议接入）

让 psql / pgAdmin / psycopg / tokio-postgres / Grafana 等 PG 生态客户端直连 PKS-DB 执行只读查询——不重复造协议轮子，协议层直接用 [pgwire](https://crates.io/crates/pgwire) crate（与 MCP 用 rmcp 同一模式），PKS 只写编排层。

**源码**: `crates/pks-pgwire/`（encode / handlers / serve；plan34 S5-批C 迁入 workspace）

## 使用方式

feature 开启（默认关闭，零开销）：

```toml
pks-db = { version = "0.x", features = ["pg-wire"] }
```

在 tokio runtime 内启动：

```rust
use std::sync::{Arc, From};
use pks_db::engine::PksDb;
use pks_db::pgwire::serve::{serve, PgWireConfig};

let db = Arc::new(PksDb::open_memory()?);
let cfg = PgWireConfig {
    addr: "127.0.0.1:7432".to_string(),
    api_key: Some(Arc::from("secret")),   // 省略时读 PKS_SERVER_API_KEY
    max_rows: 10_000,                     // 单查询行数上限（内存保护）
};
tokio::spawn(serve(db, cfg));
```

客户端按普通 PG 连（默认端口 7432 = 5432 + 2000 偏移，避免与真 PG 冲突）：

```bash
PGPASSWORD=secret psql -h 127.0.0.1 -p 7432 -U postgres -c "SELECT id, name FROM users"
```

## v1 范围与安全模型

| 面 | 行为 |
|:---|:---|
| 认证 | cleartext 密码 = `PKS_SERVER_API_KEY`（与 HTTP 入口同凭证面）；无 Key 时拒绝所有登录（fail-closed） |
| 只读门 | 只放行 `SELECT`（SQL 解析后仅 `Statement::Query` 通过）；写语句返回 SQLSTATE `0A000` |
| 执行路径 | 复用 `PksSessionContext::sql_dataframe()`（DataFusion 计划 + 执行），schema→PG 列类型自动映射 |
| 查询协议 | simple query + extended query（prepared statement，tokio-postgres/psycopg3 同款路径） |
| 类型映射 | Int8/Int16→INT2、Int32→INT4、Int64→INT8、Decimal→NUMERIC、其余降级 TEXT |
| 行数保护 | 超出 `max_rows` 静默截断（command tag 显示实际返回行数） |

## 实现原理

`serve` 监听 TCP → 每连接 `pgwire::tokio::process_socket`；`PksAuthSource` 校验密码、`PksSimpleQueryHandler`/`PksExtendedQueryHandler` 消化查询（只读分类 → DataFusion 执行 → `record_batches_to_data_rows` 文本编码）。

冒烟测试 `tests/pgwire_smoke.rs`：裸协议客户端（手编 PG v3 帧）覆盖认证对/错、simple/extended 查询、只读拒绝四条路径，零额外依赖。
