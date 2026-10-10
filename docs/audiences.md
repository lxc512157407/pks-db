# 你是谁？

PKS-DB 涵盖从嵌入式存储到 AI Agent 记忆、从向量检索到信创加密的广泛能力。
不同背景的读者关心的重点不同，本页帮你快速找到**属于自己的学习路径**。

---

??? tip "快速定位"
    | 你是… | 最关心的 | 直接跳转 |
    |:---|:---|:---|
    | AI Agent 开发者 | DSQP JSON、记忆、向量检索 | [:octicons-arrow-right-16: AI Agent 开发者](#ai-agent-开发者) |
    | 后端工程师 | Rust API、性能、存储引擎 | [:octicons-arrow-right-16: 后端工程师](#后端工程师) |
    | 数据库研究者 | 架构论文、前沿特性 | [:octicons-arrow-right-16: 数据库研究者](#数据库研究者) |
    | Python 开发者 | SDK、ctypes、零安装 | [:octicons-arrow-right-16: Python 开发者](#python-开发者) |
    | 项目决策者 | 选型对比、安全合规 | [:octicons-arrow-right-16: 项目决策者](#项目决策者) |

---

## AI Agent 开发者

> 你在用 Claude、GPT、Gemini 等 LLM 构建智能体，需要让 Agent 安全地读写数据。

**你最关心的**：

- AI 怎么用 JSON 描述查询意图（不用拼 SQL）
- Agent 记忆怎么存、怎么回忆
- 向量检索、全文检索、混合搜索怎么用
- 如何通过 MCP 协议连接 PKS-DB

**推荐阅读顺序**：

1. **[5 分钟 Hello World](hello-world.md)** — 先跑通一个完整流程
2. **[DSQP 协议](dsqp.md)** — 理解 9 个操作和 JSON 格式
3. **[Agent Memory 记忆系统](features/agent-memory.md)** — remember / recall 操作
4. **[HNSW 向量检索](search/hnsw.md)** — 语义搜索核心
5. **[BM25 全文检索](search/bm25.md)** — 关键词搜索
6. **[混合检索 (RRF)](search/hybrid.md)** — 文本 + 向量融合搜索
7. **[Pipeline 工作流](features/pipeline.md)** — 多步骤条件编排

!!! example "AI Agent 典型场景"
    ```json
    // Agent 记住用户偏好
    {"operation": "memory", "action": "remember",
     "data": {"content": "用户喜欢用 Python"}, "ttl": 3600}

    // Agent 回忆相关记忆
    {"operation": "memory", "action": "recall",
     "query_text": "用户喜欢什么编程语言", "top_k": 5}
    ```

---

## 后端工程师

> 你在用 Rust / Go / Java 构建后端服务，需要一个高性能嵌入式数据库。

**你最关心的**：

- Rust API 怎么调用
- Bitcask 存储引擎的原理和性能
- 事务支持（批量事务、Saga 补偿）
- 延迟和吞吐量数据

**推荐阅读顺序**：

1. **[5 分钟 Hello World](hello-world.md)** — Rust API 基本用法
2. **[架构设计](architecture.md)** — 五层存储架构总览
3. **[Bitcask KV 存储](storage/bitcask.md)** — 存储引擎原理
4. **[Zone Map 统计索引](storage/zone-map.md)** — 数据跳过优化
5. **[二级索引](storage/secondary-index.md)** — 字段级精确索引
6. **[Saga 事务编排](features/saga.md)** — 跨表补偿事务
7. **[SM4-GCM 加密](storage/sm4-encrypt.md)** — 国密合规
8. **[性能指标](benchmarks/benchmark_results.md)** — 基准测试数据

!!! info "性能一览"
    | 场景 | 延迟 |
    |:---|:---|
    | 主键点查（Bitcask） | < 5μs |
    | 向量搜索（HNSW，百万数据） | < 1ms |
    | 全文检索（BM25） | < 10ms |
    | 混合搜索（BM25 + HNSW） | < 15ms |

---

## 数据库研究者

> 你关注数据库前沿技术、顶会论文实现、新型存储架构。

**你最关心的**：

- 架构创新点（DSQP 直译执行、无 SQL 层）
- 顶会论文的实现深度（SIGMOD / VLDB / ICLR / ICML）
- 学习型索引、自优化引擎、向量量化等前沿方向
- 与现有系统的学术对比

**推荐阅读顺序**：

1. **[架构设计](architecture.md)** — 五层架构与设计哲学
2. **[DSQP 协议](dsqp.md)** — 协议设计论证与对比分析
3. **[研究方向总览](research/overview.md)** — 论文实现全景
4. **[Learned Index](features/learned-index.md)** — HIRE / Self-Designing 学习索引
5. **[HNSW 向量检索](search/hnsw.md)** — HNSW 优化（Ada-ef、RNG 剪枝、质量早停）
6. **版本历史（仓库根 CHANGELOG.md）** — 60+ 篇论文的演进历程
7. **[版本路线图](roadmap.md)** — 未来规划与论文调研

!!! abstract "论文实现规模"
    PKS-DB 已深度实现 **60+ 篇顶会论文**，覆盖索引层、搜索层、量化层、语义层、图检索层、
    GPU 层、持续学习层共 **7 个层次**。详见 [研究方向总览](research/overview.md)。

---

## Python 开发者

> 你用 Python 做数据分析、AI 应用、脚本工具，想零门槛使用嵌入式数据库。

**你最关心的**：

- Python SDK 怎么用（不用编译 Rust？）
- DSQP JSON 怎么构造
- 能不能当 SQLite 的替代品
- 向量检索和全文检索好不好用

**推荐阅读顺序**：

1. **[5 分钟 Hello World](hello-world.md)** — Python 标签页完整流程
2. **[快速开始](getting-started.md)** — 全部操作速查
3. **[DSQP 协议](dsqp.md)** — 理解 JSON 请求格式
4. **[自适应中文分词](search/tokenizer.md)** — 中文全文检索
5. **[混合检索 (RRF)](search/hybrid.md)** — 语义 + 关键词
6. **[TTL 自动过期](features/ttl.md)** — 会话 / 缓存场景
7. **[常见问题 FAQ](faq.md)** — 从 SQLite 迁移等问题

!!! tip "零安装设计"
    Python SDK 通过 `ctypes` 直接调用编译好的动态库，**不依赖 PyO3、不发布到 PyPI**。
    只需一个 `pks_db.dll` 文件，`from pksdb import PksDb` 即可使用全部功能。

    ```python
    from pksdb import PksDb
    db = PksDb()
    db.execute({"operation": "select", "table": "users"})
    ```

---

## 项目决策者

> 你在评估技术选型，关注安全合规、成本、可维护性和团队适配。

**你最关心的**：

- 和 SQLite / Redis / PostgreSQL 相比有什么优势
- 安全性（注入防护、加密、审计）
- 信创合规（国密 SM4）
- 团队学习成本和迁移难度

**推荐阅读顺序**：

1. **[首页](index.md)** — 一分钟了解 PKS-DB
2. **[DSQP 协议](dsqp.md)** — 安全设计章节（注入防护、白名单、SSRF 防护）
3. **[SM4-GCM 加密](storage/sm4-encrypt.md)** — 国密合规详情
4. **[安全沙箱](features/sandbox.md)** — 操作白名单与表级权限
5. **[架构设计](architecture.md)** — 整体架构可维护性
6. **版本历史（仓库根 CHANGELOG.md）** — 项目成熟度与迭代速度
7. **[常见问题 FAQ](faq.md)** — 选型决策常见疑问

!!! note "核心选型价值"
    | 维度 | 传统数据库 | PKS-DB |
    |:---|:---|:---|
    | 查询语言 | SQL（字符串拼接） | DSQP（结构化 JSON） |
    | 注入风险 | SQL 注入 | 无（协议层验证） |
    | 向量检索 | 需要插件（pgvector） | 内置 HNSW |
    | 全文检索 | 需要插件 | 内置 BM25 |
    | Agent 记忆 | 无 | 内置 Remember / Recall |
    | 加密 | 需要扩展 | 内置 SM4-GCM 国密 |
    | 部署方式 | 独立服务进程 | 嵌入式（进程内调用） |

---

## 找不到你的角色？

如果你的背景不在以上五类中，推荐按这个通用顺序阅读：

1. **[5 分钟 Hello World](hello-world.md)** — 先动手跑通
2. **[首页](index.md)** — 建立整体认知
3. **[架构设计](architecture.md)** — 理解技术全貌
4. **[DSQP 协议](dsqp.md)** — 掌握核心交互方式
5. **[常见问题 FAQ](faq.md)** — 解决具体疑问
