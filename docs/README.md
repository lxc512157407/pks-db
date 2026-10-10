# PKS-DB 文档中心

<p align="center">
  <strong>AI Agent 原生嵌入式数据库 — DSQP 协议原生支持</strong>
</p>

<p align="center">
  <a href="#快速开始">快速开始</a> •
  <a href="#渐进式教程">渐进式教程</a> •
  <a href="#mcp-集成推荐">MCP 集成</a> •
  <a href="#用户指南">用户指南</a> •
  <a href="#技术文档">技术文档</a> •
  <a href="#底层开发">底层开发</a> •
  <a href="#社区">社区</a>
</p>

---

## 👋 欢迎来到 PKS-DB

PKS-DB 是一款专为 AI Agent 设计的原生嵌入式数据库。它通过 **MCP 协议**把全部能力暴露给 AI Agent——你只需要用自然语言告诉 AI 你要做什么，AI 自动构造 DSQP JSON，数据库智能路由到最优引擎。

> **你不需要写 SQL。你不需要手搓 JSON。你只需要说话。**

### ✨ 核心特性

| 特性 | 说明 |
|:---|:---|
| **零 SQL** | DSQP 协议直译执行，没有 SQL 注入风险 |
| **纯 Rust** | 编译期内存安全，无 C/C++ 依赖链 |
| **嵌入式** | 无需独立服务进程，进程内调用 |
| **Bitcask 引擎** | 自研 Bitcask，mmap + hash index |
| **混合检索** | BM25 全文 + HNSW 向量 + RRF 融合 |
| **Agent 记忆** | Remember / Recall 语义记忆（MemGPT 论文） |
| **国密加密** | SM4-GCM 国密加密，信创合规 |
| **事务编排** | Saga 补偿事务 + Pipeline 工作流 |

---

## 🚀 快速开始

| 文档 | 阅读时间 | 适用人群 |
|:---|:---|:---|
| [3 分钟 Hello World](hello-world.md) | ⏱️ 3 分钟 | 新手，想快速体验 |
| [快速开始](getting-started.md) | ⏱️ 10 分钟 | 想深入了解核心概念 |
| [安装指南](../INSTALL.md) | ⏱️ 5 分钟 | 想编译/部署项目 |

---

## 🔌 MCP 集成（推荐）

> **这是使用 PKS-DB 的主要方式。** 你不需要写代码——打开 AI 编辑器，说话就行。

| 文档 | 阅读时间 | 说明 |
|:---|:---|:---|
| [MCP 总览与快速接入](mcp/quickstart.md) | ⏱️ 5 分钟 | MCP 协议接入 |
| [MCP 框架集成](mcp/frameworks.md) | ⏱️ 10 分钟 | LangChain / LlamaIndex 等框架接入 |
| [Schema 设计](guides/schema.md) | ⏱️ 5 分钟 | 表结构与字段定义 |
| [性能调优](guides/performance.md) | ⏱️ 10 分钟 | 缓存配置、批量操作 |
| [安全与加密](guides/security.md) | ⏱️ 5 分钟 | SM4 加密、权限控制 |
| [从 SQLite 迁移](guides/migration.md) | ⏱️ 10 分钟 | SQL 到 DSQP 映射 |

---

## 📚 用户指南

### 核心概念

| 文档 | 说明 |
|:---|:---|
| [DSQP 协议规范](dsqp.md) | DSQP v1.6 完整协议定义 |
| [架构设计](architecture.md) | 分层 + 横切面架构详解 |
| [事务设计](deep-dive/TRANSACTION_DESIGN.md) | 四种事务模式详解 |

### 功能指南

| 文档 | 说明 |
|:---|:---|
| [默认行级安全（归属章）](features/ownership-rls.md) | 每用户默认只见自己的行，零策略配置 |
| [BM25 全文检索](search/bm25.md) | 中文分词、全文搜索、RRF 融合 |
| [HNSW 向量检索](search/hnsw.md) | 向量相似度检索、索引构建 |
| [Agent Memory 记忆系统](features/agent-memory.md) | Remember / Recall / Forget |
| [Saga 补偿事务](features/saga.md) | 分布式事务编排 |
| [Pipeline 工作流](features/pipeline.md) | 多步骤条件路由 |
| [SM4-GCM 加密](storage/sm4-encrypt.md) | 国密加密、字段级保护 |

---

## 🔧 技术文档

| 文档 | 说明 |
|:---|:---|
| [Bitcask 存储引擎](storage/bitcask.md) | Bitcask L0 热区行缓冲实现 |
| [Zone Map 索引](storage/zone-map.md) | 列级统计索引 |
| [Bloom Filter 布隆过滤器](storage/bloom-filter.md) | 快速 key 不存在判断 |
| [自适应缓存](features/adaptive-cache.md) | TinyLFU + LITune 智能调优 |
| [学习索引](features/learned-index.md) | LAI 学习索引 |
| [归属章 RLS 深度设计](deep-dive/ownership-rls-design.md) | 默认行级安全的攻击向量反证与决策依据 |

---

## 🔧 底层开发

> 需要编程嵌入或深度定制的开发者使用。普通用户请看上面的 [MCP 集成](#mcp-集成推荐)。

| 文档 | 说明 |
|:---|:---|
| [Rust API](guides/rust-api.md) | Rust 原生库直接调用 |
| [Python SDK](guides/python-sdk.md) | Python ctypes 零依赖集成 |

---

## 👨‍💻 开发指南

| 文档 | 说明 |
|:---|:---|
| [贡献指南](../CONTRIBUTING.md) | 如何参与贡献代码 |
| [行为准则（仓库根）](../CODE_OF_CONDUCT.md) | 行为准则 |
| [安全政策（仓库根）](../SECURITY.md) | 漏洞报告流程 |
| [开发治理](GOVERNANCE.md) | 代码质量门禁 / 测试分层 / 发布节奏 |
| [版本路线图](roadmap.md) | 维护中的版本路线图 |
| [Crate 职责登记册](crate-responsibilities.md) | 每个 crate 一句职责（31+3） |
| [Plan 编号登记册](plan-index.md) | 全部 plan 文件状态台账 |
| [功能与文件定位地图](feature-inventory/crate-map.md) | crate → 模块 → 文件功能速查 |

---

## 🔍 参考文档

| 文档 | 说明 |
|:---|:---|
| [常见问题 FAQ](../FAQ.md) | 常见问题解答 |
| [DSQP API 参考](reference/api.md) | 9 个操作完整签名与示例 |
| [错误代码参考](reference/error-codes.md) | 错误码解释 |
| [操作符参考](reference/operators.md) | DSQP 过滤运算符大全 |
| [性能基准](benchmarks/index.md) | 性能测试报告 |

---

## 🧪 测试与验证

| 文档 | 说明 |
|:---|:---|
| [测试组织标准 v2.0](TEST_STANDARDS.md) | 测试体系分层标准（描述现状）+ 差距清单与路线图 |
| [形式化验证（TLA+）](formal-verification/README.md) | Raft / Lease / WAL / 事务 / 选举 Safety 规约 + TLC 实跑结果 + 负向用例 |
| [规约↔实现字段级对照](formal-verification/SPEC_IMPL_MAP.md) | 改生产共识/事务源码时的复核清单 |
| [测试体系评估](test-system-audit-20260928.md) | 对比顶级开源数据库的 12 维覆盖度评估（含当日更新补记） |
| [测试资产清理 SOP](test-asset-cleanup-sop.md) | 堆积资产治理流程 + 配套 `scripts/scan-test-assets.sh` |

---

## 📊 项目统计

| 指标 | 数值 | 测量口径 |
|:---|:---|:---|
| MCP 协议版本 | 2025-11-25 | — |
| DSQP 协议版本 | v1.6 | `DsqpOperation::SUPPORTED_PROTOCOL_VERSION`（`crates/pks-common/src/protocol_types/operation/mod.rs`） |
| 协议面 | 5 | DSQP/HTTP · RESP(Redis) · pgwire(PostgreSQL) · mywire(MySQL) · MCP |
| Workspace crate | 31 + 3 插件 | `ls crates/` + `ls plugins/`（2026-10-09 实测） |
| 底层引擎数 | 60+ | `docs/roadmap.md` 论文采纳口径 |
| 测试用例 | 31000+ | `#[test]` 30340 + `#[tokio::test]` 838（2026-10-09 grep 实测，含集成 tests/） |
| 单条 INSERT 延迟 | ~500ns | DSQP 端到端（含解析+校验+存储） |
| 行写批量吞吐 | ~15.6M rows/s | DSQP 行写 batch=1000（3列） |
| **PAX 列写吞吐（3列）** | **~1.8亿 rows/s** | insert_many_typed batch=1000 |
| **PAX 列写吞吐（25列）** | **~2100万 rows/s** | insert_many_typed batch=1000 |
| ColumnarInsert 吞吐 | ~2.9M rows/s | DSQP 列写 batch=1000（3列） |
| 混合检索延迟（50K 数据） | ~2.4ms | HNSW+BM25 RRF 融合 |
| 加密开销 | 28 bytes/record | SM4-GCM |

> **性能数字说明**：以上数字来自 `dsqp_e2e_bench`（`cargo bench --features manual-bench --bench dsqp_e2e_bench`）。
>
> - **行写/单条**：走 `PksDb::execute()` 完整业务链路（DSQP 解析 → 校验 → 存储）
> - **PAX 列写**：`PaxBackend::insert_many_typed` 原生 API（rayon 并行构建 ColumnBlock），是列写峰值吞吐
> - **ColumnarInsert**：走 `PksDb::execute()` 完整链路的列写路径
> - 列写吞吐随列数线性衰减（内存带宽约束），3列=1.8亿 / 25列=2100万 / 100列=565万
>
> 内存模式（无 fsync/WAL 落盘）。

---

## 🤝 社区

- **问题反馈**：[GitHub Issues](https://github.com/lxc512157407/pks-db/issues)
- **讨论交流**：GitHub Discussions
- **贡献代码**：查看 [贡献指南](../CONTRIBUTING.md) 和 [文档治理标准](DOCS_STANDARD.md)

---

## 📄 License

PKS-DB 采用 [Apache-2.0 License](../LICENSE) 开源协议。
