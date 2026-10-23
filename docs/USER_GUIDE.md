# PKS-DB 用户手册

完整的 PKS-DB 使用指南，涵盖所有核心功能和高级特性。

---

## 目录

- [基本概念](#基本概念)
- [核心操作](#核心操作)
- [高级功能](#高级功能)
- [配置管理](#配置管理)
- [性能优化](#性能优化)
- [安全最佳实践](#安全最佳实践)

---

## 基本概念

### 什么是 PKS-DB？

PKS-DB 是一款 **AI Agent 原生嵌入式数据库**，采用 **DSQP（Declarative System Query Protocol）** 协议，直接执行 JSON 格式的声明式指令。

### 核心特性

- ✅ **零 SQL 注入**：协议层验证，无 SQL 解析
- ✅ **多模态查询**：向量、全文、结构化数据混合搜索
- ✅ **AI 原生**：内置自动向量和语义缓存
- ✅ **嵌入式**：单文件部署，无外部依赖
- ✅ **高性能**：自研 Bitcask 引擎，支持 GPU 加速

### 架构概览

```
┌─────────────┐
│  AI Agent   │
└──────┬──────┘
       │ DSQP (JSON)
       ▼
┌─────────────────┐
│   PKS-DB Core   │
│  ┌───────────┐  │
│  │ Bitcask   │  │ ← 存储引擎
│  ├───────────┤  │
│  │   HNSW    │  │ ← 向量索引
│  ├───────────┤  │
│  │   BM25    │  │ ← 全文检索
│  └───────────┘  │
└─────────────────┘
```

---

## 核心操作

### 1. 数据插入

#### 单行插入

```json
{
  "operation": "insert",
  "table": "users",
  "data": {
    "id": 1,
    "name": "Alice",
    "age": 30
  }
}
```

#### 批量插入

```json
{
  "operation": "insert",
  "table": "users",
  "data": [
    {"id": 1, "name": "Alice", "age": 30},
    {"id": 2, "name": "Bob", "age": 25},
    {"id": 3, "name": "Charlie", "age": 35}
  ]
}
```

### 2. 数据查询

#### 全表查询

```json
{
  "operation": "select",
  "table": "users"
}
```

#### 条件查询

```json
{
  "operation": "select",
  "table": "users",
  "filter": {
    "age": {"$gt": 25, "$lte": 35}
  }
}
```

#### 投影查询

```json
{
  "operation": "select",
  "table": "users",
  "fields": ["name", "age"],
  "filter": {"city": "北京"}
}
```

### 3. 数据更新

```json
{
  "operation": "update",
  "table": "users",
  "filter": {"id": 1},
  "data": {
    "age": 31
  }
}
```

### 4. 数据删除

```json
{
  "operation": "delete",
  "table": "users",
  "filter": {"id": 1}
}
```

---

## 高级功能

### 1. 向量搜索

#### 准备向量数据

```json
{
  "operation": "insert",
  "table": "docs",
  "data": {
    "id": 1,
    "title": "机器学习入门",
    "embedding": [0.1, 0.2, 0.3, ...]
  }
}
```

#### 向量搜索

```json
{
  "operation": "vector_search",
  "table": "docs",
  "query_vector": [0.15, 0.25, 0.35, ...],
  "top_k": 10,
  "ef_search": 100
}
```

### 2. 全文检索

#### 创建全文索引

```json
{
  "operation": "create_fulltext_index",
  "table": "articles",
  "fields": ["title", "content"]
}
```

#### BM25 搜索

```json
{
  "operation": "fulltext_search",
  "table": "articles",
  "query_text": "机器学习 深度学习",
  "top_k": 10
}
```

### 3. 混合搜索（RRF）

```json
{
  "operation": "hybrid_search",
  "table": "docs",
  "text_query": "机器学习算法",
  "query_vector": [0.1, 0.2, ...],
  "top_k": 10,
  "rrf_k": 60
}
```

### 4. 聚合查询

```json
{
  "operation": "aggregate",
  "table": "orders",
  "group_by": "category",
  "aggregations": {
    "total_amount": {"$sum": "amount"},
    "avg_amount": {"$avg": "amount"},
    "count": {"$count": "*"}
  }
}
```

### 5. 事务支持

#### 开始事务

```json
{
  "operation": "begin_transaction"
}
```

#### 提交事务

```json
{
  "operation": "commit",
  "transaction_id": "txn_123"
}
```

#### 回滚事务

```json
{
  "operation": "rollback",
  "transaction_id": "txn_123"
}
```

---

## 配置管理

### 环境变量

| 变量名 | 说明 | 默认值 |
|--------|------|--------|
| `PKS_DATA_DIR` | 数据目录 | `./data` |
| `PKS_LOG_LEVEL` | 日志级别 | `info` |
| `PKS_SERVER_API_KEY` | wire 协议（pgwire/mywire/RESP AUTH）认证口令；未设 = 拒绝所有登录（fail-closed） | - |
| `PKS_MAX_CONNECTIONS` | wire 协议（pgwire/mywire）最大并发连接数；0 = 无限制 | `200` |
| `PKS_CACHE_SIZE_MB` | 缓存大小 | `1024` |
| `PKS_MYWIRE_TLS_CERT` / `PKS_MYWIRE_TLS_KEY` | mywire TLS 证书/私钥 PEM 路径（须 `tls` feature 编译；两者必须同时设置） | - |
| `PKS_RESP_MAXMEMORY` | RESP 内存上限（如 `100mb`/`1gb`/`0`；0 = 不限制；运行期可 `CONFIG SET maxmemory` 覆盖） | `0` |
| `PKS_RESP_MAXMEMORY_POLICY` | RESP 淘汰策略（noeviction/allkeys-random/allkeys-lru/allkeys-lfu/volatile-random/volatile-lru/volatile-lfu/volatile-ttl；LRU/LFU 为真实 per-key 访问统计，BATCH-126） | `noeviction` |
| `PKS_RESP_AUTH` | RESP 共享口令（requirepass 语义） | - |

### 配置文件

复制模板并修改：

```bash
cp config/pks.toml.example ~/pks.toml
# 编辑配置
pks-db --config ~/pks.toml
```

---

## 性能优化

### 1. 索引优化

```json
{
  "operation": "create_index",
  "table": "users",
  "fields": ["age", "city"]
}
```

### 2. 批处理

```bash
# 批量插入比单次插入快 10-100 倍
pks-cli bulk-insert users data.json
```

### 3. 连接池

```toml
[performance]
max_connections = 1000
worker_threads = 16
```

---

## 安全最佳实践

### 1. 启用 TLS

```toml
[security]
tls_enabled = true
tls_cert = "/etc/pks/tls/cert.pem"
tls_key = "/etc/pks/tls/key.pem"
```

### 2. 访问控制

```toml
[security.access_control]
enabled = true
config_file = "/etc/pks/access_control.toml"
```

### 3. 审计日志

```toml
[security]
audit_enabled = true
audit_log_path = "/var/log/pks-db/audit.log"
```

---

## 数据迁移

### 导入数据

```bash
# 同步导入（阻塞直到完成）
curl -X POST http://localhost:8080/api/import/execute \
  -H "Content-Type: application/json" \
  -d '{"file_path":"/data/users.csv","format":"csv","target_table":"users","write_mode":"append"}'

# 异步导入（立即返回 task_id）
curl -X POST http://localhost:8080/api/migration/execute \
  -H "Content-Type: application/json" \
  -d '{"file_path":"/data/users.csv","format":"csv","target_table":"users","write_mode":"append"}'
```

### 查询任务进度

```bash
curl "http://localhost:8080/api/migration/tasks/detail?task_id=task_20260803_001"
```

### 导出数据

```bash
curl "http://localhost:8080/api/admin/export?table=users&format=parquet" -o users.parquet
```

### 迁移调度（定时增量同步）

```bash
# 创建调度规则
curl -X POST http://localhost:8080/api/migration/schedules \
  -H "Content-Type: application/json" \
  -d '{
    "name": "每小时同步 orders",
    "cron": "0 * * * *",
    "source": "/data/orders.csv",
    "format": "csv",
    "target_table": "orders",
    "write_mode": "append",
    "incremental": true,
    "timestamp_field": "updated_at",
    "max_retries": 3,
    "retry_backoff_secs": 60,
    "notify_url": "https://hooks.example.com/notify"
  }'
```

前端页面：`/migration-schedules`

### 版本管理

```bash
# 查看某表的所有迁移版本
curl "http://localhost:8080/api/migration/versions?target_table=orders"
```

前端页面：`/migration-versions`

---

## 更多信息

- [完整 API 参考](reference/api.md)
- 安装指南（仓库根 INSTALL.md）
- [故障排查](TROUBLESHOOTING.md)
- [FAQ](faq.md)

---

**最后更新**：2026-07-12
**适用版本**：v0.8.3+