# PKS-DB 文档索引

完整的 PKS-DB 文档导航和快速查找指南。

---

## 📚 快速导航

### 新手入门
- **[快速开始](getting-started.md)** - 5分钟体验 PKS-DB
- **[安装指南（仓库根 INSTALL.md）](getting-started.md)** - 详细的安装说明
- **[FAQ 常见问题](faq.md)** - 解答常见疑问
- **[术语表](glossary.md)** - 理解专业术语

### 用户文档
- **[用户手册](USER_GUIDE.md)** - 完整的使用指南
- **[最佳实践](BEST_PRACTICES.md)** - 生产环境建议
- **[API 参考](reference/api.md)** - 完整的 API 文档

---

## 🏗️ 核心架构

### 系统设计
- **[架构概览](architecture.md)** - 系统架构设计
- **[API 稳定性](archive/old-reports/api-stability.md)** - API 兼容性保证
- **[稳定性](stability.md)** - 系统稳定性设计

### 协议规范
- **[DSQP 协议](dsqp.md)** - 声明式查询协议
- **[DSQP 对齐计划](deep-dive/DSQP_ALIGNMENT_PLAN.md)** - 协议实现细节

---

## 🔧 功能模块

### 存储引擎
- **[Bitcask 存储引擎](storage/bitcask.md)** - LSM 存储引擎
- **[二进制编解码](storage/binary-codec.md)** - 数据序列化
- **[SM4 加密](storage/sm4-encrypt.md)** - 国密加密存储
- **[二级索引](storage/secondary-index.md)** - 索引机制
- **[Zone Map](storage/zone-map.md)** - 数据分区优化

### 搜索功能
- **[HNSW 向量搜索](search/hnsw.md)** - 高性能向量索引
- **[BM25 全文检索](search/bm25.md)** - 全文搜索引擎
- **[混合搜索](search/hybrid.md)** - RRF 混合检索
- **[分词器](search/tokenizer.md)** - 文本分词

### 核心特性
- **[TTL 生存时间](features/ttl.md)** - 数据过期机制
- **[Saga 事务](features/saga.md)** - 长事务管理
- **[Agent 记忆](features/agent-memory.md)** - AI 记忆功能
- **[语义缓存](features/adaptive-cache.md)** - 智能缓存
- **[学习索引](features/learned-index.md)** - 自学习索引
- **[CRDT 支持](features/crdt.md)** - 冲突复制数据类型

### v0.9 新能力
- **[Raft 安全修复](raft-safety-fixes-plan.md)** - 分布式 Raft 七项安全修复（Multi-Raft/自动分片）
- **[隔离级别声明](isolation-level-declaration.md)** - 事务隔离正式定级
- **[隔离异常矩阵](isolation-anomaly-matrix.md)** - 隔离语义测试矩阵
- **[多形态内核](multi-form-kernel.md)** - 嵌入式/C/S/分布式/AI 原生/云原生一套内核
- **[插件市场](plugin-market.md)** - PksHook 插件生态规划
- **[市场定位](market-positioning.md)** - 竞争定位与差异化
- **[开源就绪](opensource-readiness.md)** - 开源发布门禁清单
- **[testhub 测试平台](plans/plan42-testhub-dsqp-native.md)** - DSQP 原生协议测试平台：夜巡数据底座 + Dashboard 测试中心 5 页（Unreleased，交付物待 git 入库）

---

## 🔨 操作指南

### 基础操作
- **[插入数据](operations/insert.md)** - 数据插入
- **[查询数据](operations/select.md)** - 数据查询
- **[更新数据](operations/update.md)** - 数据更新
- **[删除数据](operations/delete.md)** - 数据删除

### 高级操作
- **[向量搜索](operations/vector-search.md)** - 向量检索
- **[混合搜索](operations/hybrid-search.md)** - 混合检索
- **[全文检索](operations/text-search.md)** - BM25 搜索
- **[聚合查询](operations/aggregate.md)** - 聚合分析

### 系统操作
- **[备份恢复](operations/backup-restore.md)** - 数据备份
- **[事务管理](operations/transaction.md)** - 事务操作
- **[视图管理](operations/views.md)** - 视图使用
- **[指标监控](operations/metrics.md)** - 性能指标

---

## 🔬 深度技术分析

### 核心技术
- **[AI 原生能力](deep-dive/ai-capabilities.md)** - AI 集成
- **[架构决策](deep-dive/architecture-decisions.md)** - 设计决策
- **[数据库前端](deep-dive/database-frontend.md)** - 前端设计
- **[多引擎支持](deep-dive/multi_engine_enabled.md)** - 引擎扩展

### 协议设计
- **[DSQP 协议审查](deep-dive/DSQP_PROTOCOL_REVIEW.md)** - 协议评审
- **[DSQP v0.5 设计](deep-dive/DSQP_V05_DESIGN.md)** - 版本设计
- **[MCP 协议](deep-dive/mcp-protocol.md)** - MCP 集成

### 系统设计
- **[搜索引擎](deep-dive/search-engine.md)** - 搜索架构
- **[存储引擎](deep-dive/storage-engine.md)** - 存储设计
- **[事务设计](deep-dive/TRANSACTION_DESIGN.md)** - 事务设计
- **[SafeGCD 设计](deep-dive/safegcd-design.md)** - 密码学优化

### 论文参考
- **[论文索引](deep-dive/papers.md)** - 学术论文引用

---

## 🔐 安全与密码学

### 密码学策略
- **[密码学策略 2026](archive/old-reports/crypto-strategy-2026.md)** - 密码学总览
- **[算法选择指南](archive/old-reports/crypto-selection-guide.md)** - 算法选择

### 国密实现
- **[国密合规](crypto-gm-compliance.md)** - SM9/CP-ABE 合规实现
- **[国密标准对比](standards/GMT_0044.5_diff_2016_vs_2025.md)** - 标准分析

---

## 📖 指南文档

### 用户指南
- **[基础 CRUD](user-guide/basic-crud.md)** - 增删改查
- **[数据过滤](user-guide/filtering.md)** - 过滤查询
- **[表关系](user-guide/table-relations.md)** - 表关联
- **[数据聚合](user-guide/aggregation.md)** - 聚合操作

### 开发指南
- **[Rust API](guides/rust-api.md)** - Rust SDK
- **[Python SDK](guides/python-sdk.md)** - Python SDK
- **[Schema 设计](guides/schema.md)** - Schema 定义
- **[性能优化](guides/performance.md)** - 性能调优
- **[安全最佳实践](guides/security.md)** - 安全配置

### 迁移指南
- **[数据库迁移](guides/migration.md)** - 迁移指南

---

## 🌟 示例代码

- **[AI Agent 示例](examples/ai-agent.md)** - AI 应用
- **[电商示例](examples/ecommerce.md)** - 电商场景
- **[语义搜索](examples/semantic-search.md)** - 向量搜索

---

## 📊 性能与基准

### 基准测试
- **[基准测试](benchmarks/bench.md)** - 性能测试
- **[测试结果](benchmarks/benchmark_results.md)** - 测试数据
- **[向量基准](benchmarks/benchmark_vector_results.md)** - 向量测试

---

## 🔄 与其他数据库对比

- **[数据库对比](comparison/database_comparison_report.md)** - 总体对比
- **[PostgreSQL](comparison/postgresql.md)** - 与 PostgreSQL 对比
- **[Redis](comparison/redis.md)** - 与 Redis 对比
- **[SQLite](comparison/sqlite.md)** - 与 SQLite 对比
- **[存储对比](comparison/storage-comparison.md)** - 存储对比

---

## 🧪 测试与质量

### 代码质量
- **[代码质量摘要](code-quality/CODE_QUALITY_SUMMARY.md)** - 质量报告
- **[源代码审计](code-quality/SOURCE_CODE_AUDIT.md)** - 审计报告

### 覆盖率报告
- **[测试覆盖率](test-system-audit-20260928.md)** - 覆盖率统计

---

## 🎯 MCP 协议

- **[快速开始](mcp/quickstart.md)** - MCP 快速入门
- **[框架集成](mcp/frameworks.md)** - 框架集成
- **[工具参考](mcp/tools.md)** - 工具文档
- **[MCP 索引](mcp/index.md)** - MCP 总览

---

## 📦 历史归档

### 重要历史
- **[启动硬化总结](archive/old-reports/launch-hardening-2026-07-12.md)** - 上线准备
- **[Bug 猎杀总结](archive/old-reports/reports/BUG_HUNTING_FINAL_SUMMARY.md)** - Bug 修复
- **[部署总结](archive/old-reports/reports/FINAL_DEPLOYMENT_SUMMARY.md)** - 部署记录

### 性能优化
- **[性能优化记录](archive/old-reports/performance/)** - 优化历史

---

## 🎓 学习路径

### 新手路径
1. [快速开始](getting-started.md) - 5 分钟体验
2. [用户手册](USER_GUIDE.md) - 学习基础操作
3. [最佳实践](BEST_PRACTICES.md) - 了解生产建议

### 开发者路径
1. [架构概览](architecture.md) - 理解系统设计
2. [API 参考](reference/api.md) - 学习 API
3. [深度分析](deep-dive/) - 深入技术细节
4. [源代码](../src/) - 阅读实现代码

### 运维路径
1. [安装指南（仓库根 INSTALL.md）](getting-started.md) - 部署安装
2. [最佳实践](BEST_PRACTICES.md) - 生产优化
3. [备份恢复](operations/backup-restore.md) - 运维操作
4. [监控指标](operations/metrics.md) - 系统监控

---

## 📞 获取帮助

- 💬 查看 [FAQ](faq.md)
- 🐛 报告问题：[Issues](https://github.com/xxx/pks-db/issues)
- 📧 邮件支持：512157407@qq.com
- 💬 社区讨论：[Discussions](https://github.com/xxx/pks-db/discussions)

---

**最后更新**：2026-09-04  
**适用版本**：v0.9.2+

## 核心定位

**PKS-DB 是主存储，不是缓存。**

| 组件 | 角色 | 说明 |
|------|------|------|
| **PKS-DB** | 主存储 | 完整数据、向量索引、文本索引、事务日志 |
| **传统数据库** | 备份 | 数据备份、未命中查询回退、数据恢复 |

```
用户应用 → PKS-DB（主存储）
    │
    ├─ 向量搜索（HNSW）
    ├─ 文本搜索（BM25）
    ├─ 混合搜索（RRF）
    └─ 异步同步到 MySQL/PG（备份）
```

## 工作原理

```
用户说话                    AI Agent                   PKS-DB
  │                          │                          │
  │ "查年龄大于25的用户"       │                          │
  │ ───────────────────────► │                          │
  │                          │ 构造 DSQP JSON            │
  │                          │ {"operation":"query",     │
  │                          │  "table":"users",         │
  │                          │  "filters":{"age":{">":25}}} │
  │                          │ ───────────────────────► │
  │                          │                          │ 智能路由 → 60+ 引擎
  │                          │                          │ Bitcask + HNSW + BM25
  │                          │  返回结果                  │
  │                          │ ◄─────────────────────── │
  │  "找到2条：Alice, Charlie" │                          │
  │ ◄─────────────────────── │                          │
```

## 为什么不直接用 SQL

| 维度 | SQL 数据库 | PKS-DB |
|:---|:---|:---|
| 谁构造查询 | AI 拼 SQL 字符串 | AI 构造结构化 JSON |
| 注入风险 | SQL 注入 | 无（协议层验证） |
| 向量检索 | 需要插件（pgvector） | 内置 HNSW |
| 全文检索 | 需要插件（pg_trgm） | 内置 BM25 + 中文分词 |
| Agent 记忆 | 无 | 内置 remember / recall |
| 事务编排 | 应用层实现 | 内置 Saga / Pipeline |
| 错误修正 | 报错码 | 返回修正建议 |
| 加密 | 需要扩展 | 内置 SM4-GCM |

## MCP 连接方式

PKS-DB 同时支持两种 MCP 传输层：

=== "stdio（Claude Desktop）"

    ```bash
    pks-db --mcp
    ```

    Claude Desktop 配置：
    ```json
    {
      "mcpServers": {
        "pks-db": {
          "command": "/path/to/pks-db",
          "args": ["--mcp"]
        }
      }
    }
    ```

=== "HTTP（远程 / Web）"

    ```bash
    pks-db --server 0.0.0.0:3000
    ```

    启动后，AI Client 连接到 `http://localhost:3000/mcp`（MCP 协议端点）。

连接后，AI Agent 自动获得 5 个 MCP 工具：

| 工具 | 用途 |
|:---|:---|
| `dsqp_execute` | 统一操作入口（9 个 DSQP 操作） |
| `create_table` | 创建表（定义 schema） |
| `list_tables` | 列出所有表 |
| `get_stats` | 数据库统计信息 |
| `admin` | 备份 / 恢复 |

## DSQP v1.6：9 个操作

AI Agent 只需要理解 9 个操作，就能驱动 60+ 个底层引擎：

| 操作 | 什么时候用 |
|:---|:---|
| `query` | 查 / 搜 / 统计（含全文检索、向量检索、混合检索） |
| `insert` | 添加 / 插入（含批量、upsert、TTL） |
| `update` | 修改 / 更新 |
| `delete` | 删除 / 移除 |
| `transact` | 事务（saga 补偿、pipeline 工作流） |
| `memory` | AI 记忆（remember / recall / forget） |
| `watch` | 实时订阅（数据变更通知） |
| `graph` | 图查询 / 知识图谱 |
| `actuate` | 控制设备 / 触发外部服务 |

## 技术指标

| 指标 | 数值 |
|:---|:---|
| MCP 协议版本 | 2025-11-25 |
| DSQP 协议版本 | v1.6 |
| 底层引擎数 | 60+ |
| 存储模块 | 15+ |
| 测试用例 | 865+ |
| 查询延迟（10K 数据） | ~442µs |
| 混合检索延迟（50K 数据） | ~2.4ms |
| 加密开销 | 28 bytes/record |
| 语言 | Rust（内存安全，零 GC） |

## 快速开始

```bash
git clone https://github.com/lxc512157407/pks-db.git
cd pks-db
cargo build --release

# 启动 MCP 服务
./target/release/pks-db --mcp
```

→ [3 分钟 Hello World](hello-world.md)

→ [快速开始](getting-started.md)
