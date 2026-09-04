# 常见问题 FAQ

关于 PKS-DB 的常见问题与解答。点击问题展开查看答案。

!!! info "没有找到你的问题？"
    可以先查阅 [DSQP 协议](dsqp.md) 和 [架构设计](architecture.md)，
    那里有更详细的技术说明。也可以在仓库提交 Issue。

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
    PKS-DB 使用 **Apache 2.0** 许可证。详见 [README](https://github.com/lxc512157407/pks-db)。

---

## 安装与编译

??? question "需要什么版本的 Rust？"
    PKS-DB 使用 **Rust Edition 2024**，要求 **Rust 1.85.0 或更高版本**（Edition 2024 在 1.85 稳定）。

    工具链由仓库根目录的 `rust-toolchain.toml` 锁定为 `stable`（含 `clippy` 和 `rustfmt` 组件）：

    ```bash
    # 安装 Rust
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

    # Clone 后进入目录，rust-toolchain.toml 会自动选择正确版本
    git clone https://github.com/lxc512157407/pks-db.git
    cd pks-db
    rustc --version   # 应输出 >= 1.85.0
    ```

??? question "在 Windows 上编译有哪些注意事项？"
    - **推荐使用 MSVC 工具链**（`x86_64-pc-windows-msvc`），安装 Visual Studio Build Tools。
    - MSVC 下 Montgomery 乘法使用块化 CIOS 实现（`cios_block_msvc.rs`），避免 MSVC 内联汇编限制。
    - GPU 加速（Vulkan）默认启用（`gpu` feature），需要 Vulkan 驱动；无驱动时自动降级为 CPU。
    - 如遇链接错误，尝试 `cargo build --no-default-features` 关闭 GPU feature。
    - 文件路径含中文/空格时，使用 `tempfile::tempdir()` 而非硬编码路径。

??? question "在 Linux 上编译有哪些注意事项？"
    - 主开发平台，CI 全量测试在 `ubuntu-latest` 运行。
    - GPU 加速需要 Vulkan SDK 和显卡驱动（`libvulkan1`）。
    - 无 GPU 环境使用 `cargo build --no-default-features`（CPU 回退）。
    - 生产构建建议 `cargo build --release`（已配置 LTO + `codegen-units = 1`）。

??? question "在 macOS 上编译有哪些注意事项？"
    - macOS 无原生 Vulkan 支持，CI 使用 `--no-default-features` 关闭 GPU feature。
    - 本地编译：`cargo build --no-default-features`。
    - Apple Silicon（M1/M2/M3）支持 ARM NEON 向量距离加速（`neon` feature）。
    - 支持 Intel 和 ARM 架构。

??? question "编译报错提示找不到 naga / ash 怎么办？"
    `naga`（GLSL→SPIR-V 编译）和 `ash`（Vulkan 绑定）是 GPU feature 的依赖。如果不需要 GPU 加速：

    ```bash
    cargo build --no-default-features
    ```

    默认 `gpu` feature 需要 Vulkan 运行时。无 GPU 环境请关闭默认 feature。

??? question "如何启用全部可选功能？"
    使用 `full` feature 组合：

    ```bash
    cargo build --features full   # http-server + remote-embed + sec-xinchuang
    ```

    各 feature 含义见 `Cargo.toml` 的 `[features]` 段。

---

## 密码学问题

??? question "PKS-DB 的国密算法符合哪些标准？"
    PKS-DB 国密算法**全自研实现**（零外部密码学依赖），基于公开国家标准文档：

    | 算法 | 标准 | 用途 |
    |:---|:---|:---|
    | SM3 | GB/T 32905-2016 | 密码杂凑算法（256-bit 哈希） |
    | SM4 | GB/T 32907-2016 | 分组密码（对称加密，GCM 模式） |
    | SM2 | GB/T 32918.1~5-2016/2017 | 椭圆曲线公钥密码（非对称加密 / 数字签名） |
    | SM9 | GM/T 0044-2025 | 标识密码算法（基于标识的加密 / 签名） |

    每个算法均通过 **KAT（Known Answer Test）** 对照国标测试向量验证，测试文件位于 `tests/<algo>_kat_tests.rs`。

??? question "SM9 配对（pairing）是怎么实现的？"
    SM9 基于双线性配对（bilinear pairing），PKS-DB 实现要点：

    - **曲线**：256-bit BN 曲线（Barreto-Naehrig），嵌入度 12。
    - **域扩张**：`Fp → Fp2 → Fp6 → Fp12`，Montgomery 域表示加速域运算。
    - **Miller Loop + Final Exponentiation**：Tate 配对的核心两步。
    - **Frobenius 映射**：用于 Final Exponentiation 中的线性变换。
    - 配对实现拆分为 `pairing/mod.rs`（入口）、`miller_loop`、`final_exp`、`frobenius`、`jacobian` 子模块（铁律 2 文件拆分）。

    性能：通过 Montgomery CIOS 乘法 + 常量时间原语优化。详见 `docs/safegcd-design.md`。

??? question "SM9 的 H1 / H2 哈希到曲线的范围为什么是 [1, n-1]？"
    根据 GM/T 0044-2025，SM9 的密码学函数 H1（加密）和 H2（签名）需要将任意长度输入映射到 
    **[1, n-1]** 范围内的整数，其中 n 是 G1/G2 群的阶。

    - **下界为 1**：0 不是合法的标量（会导致退化点）。
    - **上界为 n-1**：n ≡ 0（mod n），同样退化。
    - 实现方式：`h mod (n-1) + 1`，确保结果落在 [1, n-1]。

    PKS-DB 在 `crypto/sm9/hash.rs` 中严格实现此范围约束，并通过 `sm9_hash_tests.rs` 验证。
    边界测试覆盖 h=0、h=n-1、h=n、h=n+1 等关键值。

??? question "国密实现是常量时间的吗？如何防边信道攻击？"
    是的。PKS-DB 密码学实现遵循常量时间原则：

    - **常量时间比较**：使用 `subtle` crate 的 `ConstantTimeEq`（不短路）。
    - **敏感内存清零**：使用 `zeroize` crate，密钥/私钥离开作用域时自动清零。
    - **模逆**：基于 `crypto-bigint` 的 safegcd 算法（已知正确实现，铁律：禁止重复造轮子）。
    - **Hedged Nonce**：确定性 + 随机扰动，抗 bad RNG + 抗故障注入（`hedged_nonce.rs`）。
    - **dudect 时序检测**：CI 门禁检测密码学原语是否存在数据依赖执行时间（`dudect-timing` job）。

??? question "SM4 加密的数据格式是什么？开销多大？"
    SM4-GCM 加密（符合 GM/T 0009），每条记录仅增加 **28 bytes** 开销（12-byte nonce + 16-byte tag）。
    加密标记存储在 value tag 的 bit 7。详见 [SM4-GCM 加密](storage/sm4-encrypt.md)。

??? question "密码学代码有 fuzz 测试吗？"
    有。核心密码学函数（SM2 sign/verify、SM3 hash、SM4 GCM、SM9 sign/verify）均有 fuzz harness，
    位于 `fuzz/fuzz_targets/`。CI 通过定时任务（`fuzz.yml`）每天运行，检测恶意输入导致的 panic。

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

??? question "Montgomery 域优化是什么？为什么能加速？"
    Montgomery 域（Montgomery domain）是一种模乘加速技术，PKS-DB 在 SM2/SM9 椭圆曲线运算中使用：

    - **原理**：将模约简转化为位移操作（避免昂贵的除法），CIOS（Coarsely Integrated Operand Scanning）算法。
    - **实现**：`crypto/field/montgomery/cios.rs`，支持 256-bit / 512-bit 寂数类型。
    - **MSVC 兼容**：`cios_block_msvc.rs` 为 MSVC 提供块化版本（绕过内联汇编限制）。
    - **效果**：SM9 配对运算的瓶颈在于 Fp12 域乘法，Montgomery 优化可显著降低延迟。

??? question "Bitcask 引擎怎么调优？"
    PKS-DB 自研 Bitcask 引擎（替代早期 emdb），关键调优参数（`pks.toml`）：

    | 参数 | 说明 | 建议 |
    |:---|:---|:---|
    | Region 大小 | 单个 Region 文件上限 | 64MB-256MB |
    | VLog 阈值 | 大 value 分离阈值 | 4KB（≥ 阈值走 WiscKey 风格分离） |
    | Group Commit | 批量提交批次大小/间隔 | 高写入场景调大 |
    | Row Cache | 行缓存容量 | 热点数据场景启用 |
    | mmap | 内存映射 | 默认启用 |

    - **写入优化**：Group Commit 无锁通道（`crossbeam-channel`）批量刷盘。
    - **读取优化**：内存哈希索引 + Zone Map 统计 + Bloom Filter 快速跳过。
    - **压缩**：Snappy（JSON 文档）/ LZ4 / Zstd（PAX 列存）。
    - 相比 emdb 早期版本，写入性能提升 **6-12 倍**。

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

## 使用问题

??? question "DSQP 协议是什么？支持哪些操作？"
    DSQP（Declarative System Query Protocol）是 PKS-DB 的查询接口，用**结构化 JSON** 替代 SQL。

    DSQP v1.6 定义了 **9 个高层操作**，自动路由到 60+ 个底层引擎：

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

??? question "支持向量检索吗？"
    **支持。** 内置 HNSW（Hierarchical Navigable Small World）向量近似最近邻算法。

    ```json
    {"operation": "vector_search", "table": "docs", "query_vector": [0.1, 0.2, 0.3], "top_k": 5}
    ```

    还支持 IVF-PQ、DiskANN、以及基于 Ada-ef（分布感知动态 ef）和 RNG 剪枝的优化。
    详见 [HNSW 向量检索](search/hnsw.md)。

??? question "支持 JSON 文档吗？"
    **支持。** DSQP 的 `data` 字段直接使用 JSON 对象，无需预定义严格 schema（Schema 是可选的）。

    - value 压缩使用 Snappy（适合 JSON 文档）。
    - 字段索引（field index）支持 JSON 字段的等值/范围查询。
    - 全文检索（BM25）可对 JSON 文本字段建索引。

??? question "支持全文检索吗？"
    **支持。** 内置 BM25 全文检索算法 + 自适应中文分词。

    ```json
    {"operation": "text_search", "table": "articles", "query_text": "Rust 数据库", "top_k": 10}
    ```

    中文分词支持自适应词典、共现统计、Aho-Corasick 多模式匹配。
    详见 [BM25 全文检索](search/bm25.md)。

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

---

## CI 与工具链

??? question "CI 有哪些 workflow？分别做什么？"
    PKS-DB CI 由 **4 个 workflow** 组成：

    | Workflow | 文件 | 说明 |
    |:---|:---|:---|
    | **CI** | `ci.yml` | 跨平台矩阵（Linux/Windows/macOS）：fmt + clippy + test + 质量脚本 |
    | **Benchmark** | `benchmark.yml` | 性能基准回归检测（criterion + benchmark-action） |
    | **API Stability** | `api-stability.yml` | SemVer 兼容性（cargo-semver-checks）+ 文档覆盖 |
    | **Security Audit** | `security-audit.yml` | cargo-audit + cargo-deny + unsafe 审计 |

    详见 [CONTRIBUTING.md](../CONTRIBUTING.md) 的 CI 门禁章节。

??? question "cargo-semver-checks 在 Windows 安装失败怎么办？"
    **症状**：`cargo install cargo-semver-checks` 在 Windows MSVC 上编译 build script 报错。

    **解决方案**（使用预编译二进制，避免源码编译）：

    ```bash
    # 方案 1：cargo-binstall
    cargo install cargo-binstall
    cargo binstall cargo-semver-checks

    # 方案 2：直接下载 Release
    # https://github.com/obi1kenobi/cargo-semver-checks/releases
    # 选择 cargo-semver-checks-x86_64-pc-windows-msvc.zip
    ```

    CI 不受影响 — 使用官方 Action `obi1kenobi/cargo-semver-checks-action@v2`。

??? question "cargo fmt --check 报格式不一致怎么办？"
    ```bash
    cargo fmt          # 一键修复
    cargo fmt --check  # 验证（应 exit 0）
    ```

    常见问题：`use` import 排序、`if` 单行展开、`assert!` 参数换行。rustfmt 全自动处理。

??? question "cargo-semver-checks 报 crate not found in registry？"
    项目未发布到 crates.io。使用 `--baseline-rev` 与 git 提交对比：

    ```bash
    cargo semver-checks --baseline-rev HEAD~1
    # 或
    just semver
    ```

??? question "cargo deny check 失败怎么排查？"
    分维度逐项检查：

    ```bash
    cargo deny check advisories   # 安全公告
    cargo deny check licenses     # 许可证
    cargo deny check bans         # 重复版本
    cargo deny check sources      # crate 来源
    ```

    常见问题：许可证不在 `deny.toml` 白名单、依赖版本重复（`cargo tree -d` 查看）。

??? question "本地如何一键跑通 CI 等价检查？"
    ```bash
    just ci              # CI 预检
    just security        # 安全扫描
    just release-check   # 发布前完整检查
    ```

    安装 just：`cargo install just`。
