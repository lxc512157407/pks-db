# 常见问题 FAQ

关于 PKS-DB 的常见问题与解答。点击问题展开查看答案。

!!! info "没有找到你的问题？"
    可以先查阅 [DSQP 协议](dsqp.md) 和 [架构设计](architecture.md)，
    那里有更详细的技术说明。

---

## 基础问题

??? question "PKS-DB 是什么？"
    **PKS-DB 是一款 AI Agent 原生嵌入式数据库**，用 Rust 编写。

    它直接执行 **DSQP（Declarative System Query Protocol）** 声明式 JSON 指令，
    不经过 SQL 解析层。内置 Bitcask 存储引擎、HNSW 向量检索、BM25 全文检索、
    RRF 混合搜索、Agent 记忆、Saga 事务、Pipeline 工作流、SM4-GCM 国密加密等能力。

    **一句话**：让 AI Agent 用 JSON 安全地操作数据，不需要拼 SQL。

??? question "PKS-DB 和 SQLite 有什么区别？"
    | 维度 | SQLite | PKS-DB |
    |:---|:---|:---|
    | 查询语言 | SQL | DSQP（结构化 JSON） |
    | 注入风险 | 有（SQL 注入） | 无（协议层验证） |
    | 向量检索 | 无（需插件） | 内置 HNSW |
    | 全文检索 | FTS5 扩展 | 内置 BM25 + 中文分词 |
    | 混合搜索 | 无 | 内置 BM25 + HNSW + RRF |
    | Agent 记忆 | 无 | 内置 Remember / Recall |
    | 事务编排 | 基础事务 | Saga 补偿 + Pipeline 工作流 |
    | 加密 | 无（需扩展） | 内置 SM4-GCM 国密 |
    | 语言 | C | Rust（内存安全） |

    两者都是嵌入式数据库，但 PKS-DB 面向 AI Agent 场景设计，
    而 SQLite 面向传统应用开发。

??? question "需要独立部署数据库服务吗？"
    **不需要。** PKS-DB 是嵌入式数据库，直接嵌入应用程序进程内调用。

    - Rust：`PksDb::open_memory()?` 一行代码即用
    - Python：`PksDb()` 一行代码即用

    没有服务端进程、没有连接池、没有网络开销、没有运维成本。

??? question "PKS-DB 是用什么语言写的？"
    **纯 Rust**。编译期内存安全，无 C/C++ 依赖链。

    通过 C ABI 导出（`extern "C"`），可以被 Python、Go、C#、Node.js 等语言通过 FFI 调用。

??? question "PKS-DB 是开源的吗？许可证是什么？"
    PKS-DB 使用 **Apache 2.0** 许可证。详见 [README](https://gitee.com/lxc.com/pks-db)。

---

## 性能问题

??? question "查询延迟大概是多少？"
    典型延迟（10K 量级数据）：

    | 场景 | 延迟 |
    |:---|:---|
    | 主键点查（Bitcask） | < 5μs |
    | 字段过滤查询 | ~442μs |
    | 向量搜索（HNSW，百万数据） | < 1ms |
    | 全文检索（BM25） | < 10ms |
    | 混合搜索（BM25 + HNSW，50K 数据） | ~2.4ms |
    | 列存扫描（PAX） | < 50ms |

    完整基准测试数据见 [性能指标](benchmark_results.md)。

??? question "内存占用大吗？"
    PKS-DB 使用 mmap + 内存哈希索引，内存占用取决于数据量。

    - 小 value 插入：约 **1,704K ops/s**
    - 点查读取：约 **2,129K ops/s**
    - 加密开销：每条记录仅增加 **28 bytes**

    Zone Map 统计索引和 Bloom Filter 可以在不加载全部数据的情况下快速跳过不相关数据。

??? question "批量插入有多快？"
    - 单条小 value 插入：**1,704K ops/s**
    - 1 万条连续插入：**1,655K ops/s**
    - 批量插入 100 条：**604 ops/s**（含 Group Commit）

    相比依赖 emdb 的早期版本，自研 Bitcask 引擎在写入性能上提升 **6-12 倍**。

??? question "数据量大了之后会怎样？能扩展吗？"
    PKS-DB 通过多种机制应对数据增长：

    - **Bitcask Region 分区**：数据按 Region 分片管理，支持旋转和封印
    - **PAX 列存引擎**：百万级以上数据自动切换列存扫描（OLAP 场景）
    - **DiskANN 磁盘向量索引**：千万级以上向量数据使用磁盘索引
    - **自动索引选择**：根据数据量自动选择 BruteForce / HNSW / DiskANN
    - **VLog KV 分离**：≥4KB 的大 value 自动分离到独立文件（WiscKey 风格）

    | 数据量 | 向量索引策略 |
    |:---|:---|
    | ≤ 1 万 | BruteForce |
    | 1 万 - 100 万 | HNSW |
    | ≥ 100 万 | DiskANN（PQ + Vamana） |

---

## 功能问题

??? question "PKS-DB 支持 SQL 吗？"
    **不直接支持 SQL。** PKS-DB 使用 DSQP（结构化 JSON）作为查询接口。

    设计理由：

    - SQL 字符串拼接存在注入风险
    - AI Agent 学习 SQL 成本高（100+ 关键字）
    - DSQP 首次正确率 ~99.5%，SQL 约 80%

    如果你需要从 SQL 迁移，可以参考 DSQP 的操作映射：

    | SQL | DSQP |
    |:---|:---|
    | `SELECT` | `"operation": "select"` |
    | `INSERT` | `"operation": "insert"` |
    | `UPDATE` | `"operation": "update"` |
    | `DELETE` | `"operation": "delete"` |

??? question "支持全文检索吗？"
    **支持。** 内置 BM25 全文检索算法 + 自适应中文分词。

    ```json
    {"operation": "text_search", "table": "articles", "query_text": "Rust 数据库", "top_k": 10}
    ```

    中文分词支持自适应词典、共现统计、Aho-Corasick 多模式匹配。
    详见 [BM25 全文检索](search/bm25.md)。

??? question "支持向量检索吗？"
    **支持。** 内置 HNSW（Hierarchical Navigable Small World）向量近似最近邻算法。

    ```json
    {"operation": "vector_search", "table": "docs", "query_vector": [0.1, 0.2, 0.3], "top_k": 5}
    ```

    还支持 IVF-PQ、DiskANN、以及基于 Ada-ef（分布感知动态 ef）和 RNG 剪枝的优化。
    详见 [HNSW 向量检索](search/hnsw.md)。

??? question "支持事务吗？"
    **支持。** 提供多种事务模式：

    - **批量事务**：`begin` / `commit` / `rollback`
    - **Saga 补偿事务**：失败时自动执行补偿操作
    - **Pipeline 工作流**：多步骤条件路由编排

    ```json
    {"operation": "begin"}
    {"operation": "insert", "table": "orders", "data": {"item": "book"}, "tx_id": 1}
    {"operation": "commit", "tx_id": 1}
    ```

    详见 [Saga 事务编排](features/saga.md) 和 [Pipeline 工作流](features/pipeline.md)。

??? question "支持数据加密吗？"
    **支持。** 内置 **SM4-GCM 国密加密**，符合 GM/T 0009 标准。

    加密开销仅每条记录 28 bytes，tag bit 7 标记是否已加密。
    详见 [SM4-GCM 加密](storage/sm4-encrypt.md)。

    还支持 SM2（非对称加密 / 签名）、SM3（哈希）、SM9（标识密码）。

??? question "支持多表关联查询吗？"
    **支持。** 通过 Entity Graph 自动推断 JOIN 路径。

    ```json
    {"operation": "select", "table": "users",
     "fields": {"users": ["name"], "orders": ["amount"]},
     "filters": {"orders": {"status": "completed"}}}
    ```

    AI 只需要用点号格式指定字段（`orders.amount`），数据库自动通过 BFS 推导 JOIN 路径。

---

## 开发问题

??? question "怎么从 Python 使用 PKS-DB？"
    三步即可：

    ```python
    from pksdb import PksDb

    db = PksDb()                                    # 1. 初始化（内存模式）
    db.create_table({"table_name": "users", ...})   # 2. 建表
    result = db.execute({"operation": "select", "table": "users"})  # 3. 查询
    ```

    Python SDK 通过 `ctypes` 直接调用编译好的动态库（`pks_db.dll`），
    **不依赖 PyO3、不需要 pip install**。

    完整流程见 [5 分钟 Hello World](hello-world.md) 的 Python 标签页。

??? question "怎么从 Rust 使用 PKS-DB？"
    ```rust
    use pks_db::{PksDb, DsqpRequest, DsqpOperation};
    use serde_json::json;

    let db = PksDb::open_memory()?;
    db.create_table(EntityDef { table_name: "users".into(), fields: vec![...], ..Default::default() })?;

    let res = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "Alice", "age": 28}),
        ..Default::default()
    })?;
    ```

    核心类型：`PksDb`（数据库实例）、`DsqpRequest`（请求）、`DsqpResponse`（响应）。

??? question "能嵌入到我现有的应用中吗？"
    **可以。** PKS-DB 是嵌入式数据库，支持以下集成方式：

    | 语言 | 集成方式 |
    |:---|:---|
    | Rust | 直接依赖 crate |
    | Python | ctypes 调用 DLL |
    | Go | CGO 调用 |
    | C# | P/Invoke 调用 |
    | Node.js | N-API / FFI |
    | C/C++ | 直接链接 |

    所有语言都通过同一套 C ABI 接口（`dsqp_init`、`dsqp_execute`、`dsqp_create_table`）调用。

??? question "怎么备份数据？"
    使用 DSQP 的 `admin` 操作进行备份和恢复：

    ```json
    // 备份
    {"operation": "admin", "action": "backup", "path": "/data/backup/users.bak"}

    // 恢复
    {"operation": "admin", "action": "restore", "path": "/data/backup/users.bak"}
    ```

    !!! warning "注意"
        `admin` 操作默认禁用，需要服务端显式配置 `admin_enabled: true`，
        且所有 admin 操作需要二次确认（`confirm` 参数）。

    对于内存模式，数据不持久化到磁盘。如需持久化，初始化时传入数据库文件路径。

??? question "怎么从 SQLite 迁移？"
    迁移的核心是将 SQL 操作映射为 DSQP JSON：

    | SQL | DSQP JSON |
    |:---|:---|
    | `SELECT * FROM users WHERE age > 20` | `{"operation": "query", "table": "users", "filters": {"age": {">": 20}}}` |
    | `INSERT INTO users VALUES (...)` | `{"operation": "insert", "table": "users", "data": {...}}` |
    | `UPDATE users SET age = 26 WHERE name = 'Alice'` | `{"operation": "update", "table": "users", "filters": {"name": "Alice"}, "data": {"age": 26}}` |
    | `DELETE FROM users WHERE name = 'Alice'` | `{"operation": "delete", "table": "users", "filters": {"name": "Alice"}}` |

    建议参考 [5 分钟 Hello World](hello-world.md) 快速上手。

---

## AI Agent 相关

??? question "AI 是怎么使用 DSQP 的？"
    AI Agent 通过以下流程使用 PKS-DB：

    1. 通过 MCP 协议连接到 PKS-DB 的 MCP Server
    2. 读取 Schema（`resources/read "pks://schema"`）了解表结构
    3. 根据用户自然语言，构造 DSQP JSON 请求
    4. 通过 `tools/call` 发送请求，获取结构化响应

    ```text
    用户："帮我查年龄大于25的用户"
        ↓ AI 理解意图
    AI 构造：{"operation": "query", "table": "users", "filters": {"age": {">": 25}}}
        ↓ 数据库执行
    返回：{"status": "success", "data": [...]}
        ↓ AI 回复用户
    ```

    AI 不需要写 SQL、不需要选引擎、不需要写 JOIN、不需要担心注入。

??? question "DSQP 支持哪些操作？"
    DSQP v1.5 定义了 **9 个高层操作**，自动路由到 60+ 个底层引擎：

    | 操作 | 用途 | 覆盖的底层能力 |
    |:---|:---|:---|
    | `query` | 查 / 搜 / 统计 | 条件查询、聚合、全文检索、向量检索、混合检索 |
    | `insert` | 添加 / 插入 | 单条插入、批量插入、upsert、TTL |
    | `update` | 修改 / 更新 | 条件更新、原子操作 |
    | `delete` | 删除 / 移除 | 条件删除 |
    | `transact` | 事务 / 批量 | begin/commit/rollback、Saga 补偿、Pipeline 工作流 |
    | `memory` | AI 记忆 | remember / recall / forget |
    | `watch` | 实时订阅 | 数据变更监听、推送通知 |
    | `graph` | 图 / 知识图谱 | 边查询、三元组、路径推理 |
    | `actuate` | 控制设备 / 触发服务 | 外部动作执行 |

    完整规范见 [DSQP 协议](dsqp.md)。

??? question "Agent 记忆系统是怎么工作的？"
    PKS-DB 内置 **Agent Memory** 模块，支持短期和长期记忆：

    - **短期记忆**：会话级，TTL 自动过期
    - **长期记忆**：持久化，自动建立 BM25 + 向量索引
    - **重要性评分**：基于访问频率和衰减因子

    ```json
    // 记住（短期，1小时过期）
    {"operation": "remember", "table": "mem",
     "data": {"content": "用户喜欢Python"}, "ttl": 3600}

    // 回忆（语义搜索）
    {"operation": "recall", "table": "mem",
     "query_text": "用户喜欢什么", "top_k": 5}
    ```

    论文支撑：MemGPT（ICLR 2024）、Generative Agents（UIST 2023）。
    详见 [Agent Memory 记忆系统](features/agent-memory.md)。

??? question "AI 构造 DSQP 请求的准确率有多高？"
    | 指标 | SQL | DSQP |
    |:---|:---|:---|
    | 首次正确率 | ~80% | **~99.5%** |
    | 修正后正确率 | ~90% | **~99.9%** |
    | 静默错误率 | ~40% | **~0.1%** |
    | Token 消耗 | 基准 | **节省 ~43%** |

    原因：DSQP 只有少量操作 + 数学运算符（`>` `>=` `<` `<=`），AI 学习成本极低；
    JSON 结构化格式无法注入；协议层返回智能错误修正建议。

??? question "PKS-DB 怎么防止 AI 执行危险操作？"
    多层安全防护：

    - **无注入风险**：JSON 结构化，不存在字符串拼接
    - **协议层验证**：操作类型、表名、字段名在执行前验证
    - **最小暴露原则**：`fields` 参数控制返回字段，敏感字段不列出就不返回
    - **操作白名单**：`actuate` 操作必须在白名单中注册
    - **SSRF 防护**：禁止 AI 通过服务调用访问内网地址
    - **敏感操作确认**：`admin` 和设备控制操作需要二次确认
    - **审计日志**：所有危险操作（delete / admin / actuate）记录完整审计日志
    - **安全沙箱**：表级权限控制 + 操作白名单
