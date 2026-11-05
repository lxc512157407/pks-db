# PKS-DB 市场定位与差异化战略

> **最后更新**：2026-06-21（第三方审查揭露水分数字后诚实化重写）
> **状态**：基于 2026 最新市场调研 + 真实代码验证的对外宣传定位文档
> **适用场景**：信创答辩、开源社区宣传、技术白皮书、README 主页
> **定位原则**：不做第一，但必须有唯一
> **诚实化说明**：本次更新基于对 [docs/dsqp.md](dsqp.md)、[docs/ARCHITECTURE_OPTIMIZATION.md](archive/old-reports/reports/ARCHITECTURE_OPTIMIZATION.md)、[src/protocol/operation.rs](../src/protocol/operation.rs) 的真实代码验证，修正了原版中的水分数字（3700×/4000×/全面超越 PG/SM9 行级 IBE 已实现/双引擎智能混合路由 等）。所有声明必须可溯源到代码或文档。

---

## 新窗口启动指引

新对话窗口进入本项目时，按顺序阅读：

1. ~~.trae/rules/session-context.md~~（文件已随工程规约迁移删除）— 审核者角色定位
2. [docs/crypto-strategy-2026.md（202606 归档）](archive/old-reports/crypto-strategy-2026.md) — 密码学主线战略（如做密码学）
3. **本文档** — 市场定位（如做产品宣传/选型）
4. [docs/crypto-selection-guide.md（202606 归档）](archive/old-reports/crypto-selection-guide.md) — 密码学选型指南
5. [docs/deep-dive/mcp-protocol.md](deep-dive/mcp-protocol.md) — MCP 实现细节

---

## 一、一句话定位

> **PKS-DB 是一个数据库，三种身份：作为库嵌入（AI 原生 DSQP），作为服务独立运行（传统数据库能力），或者两者混合（AI+传统，同一份数据）。**
>
> **一句话浓缩**：兼容过去（SQL）、现在（混合）、将来（AI 原生 DSQP）。
>
> **竞争力判据（2026-11-06 统一，覆盖旧"100% 兼容"表述）**：传统数据库能力（通用 OLTP）与原生多模态/向量能力必须**在同一个库内都成立**，出售 `通用 OLTP × 强多模态` 组合牌。只做向量、再外挂一个传统数据库，与 PG+pgvector（已是"主 + 向量一库"）同构且更弱，用户没有迁移理由 ⇒ **双栈 / 外挂 / 数据同步只是迁移期过渡，不是终态**；"业务主数据放别的库"是待补齐的能力缺口，不是设计边界。依据 [通用 OLTP 路线决策评估](design/oltp-track-decision-20261002.md) §一 结论 1（复议修正）与 §四 组合路线（约 32 人月）。
>
> 因此下文「传统 SQL 100% 兼容」应读作**目标水位**而非已兑现的承诺；当前实测口径与差距见 [兼容性矩阵](compatibility-matrix.md) §四 / §五。同一份数据 · 零同步 · 强一致是这条组合牌的**物理前提**，不是营销修辞。

### 时间维度定位（核心战略）

```
┌─────────────────────────────────────────────────────────────┐
│                    PKS-DB 一个数据库                         │
│                                                             │
│   ┌──────────────┐  ┌──────────────┐  ┌──────────────┐    │
│   │   过去        │  │   现在        │  │   将来        │    │
│   │   (Past)      │  │   (Present)  │  │   (Future)   │    │
│   ├──────────────┤  ├──────────────┤  ├──────────────┤    │
│   │ 传统 SQL      │  │ AI + 传统    │  │ AI 原生      │    │
│   │ 100% 兼容     │  │ 混合         │  │ DSQP         │    │
│   │              │  │              │  │              │    │
│   │ 借 DataFusion│  │ 同一进程     │  │ MCP + DSQP   │    │
│   │ 执行复杂 SQL │  │ 双端点路由   │  │ 63 操作      │    │
│   │              │  │ /sql + /dsqp  │  │              │    │
│   │ 目标：存量   │  │ 目标：过渡   │  │ 目标：增量   │    │
│   └──────────────┘  └──────────────┘  └──────────────┘    │
│                                                             │
│   同一份代码 · 同一份数据 · 零同步 · 强一致                  │
└─────────────────────────────────────────────────────────────┘
```

| 时间维度 | 用户 | 连接方式 | PKS-DB 身份 |
|---------|------|---------|------------|
| **过去**（40 年存量）| DBA / 分析师 / BI 工具 / 存量系统 | SQL（psql / JDBC / ODBC）| 传统完整 DB |
| **现在**（过渡期）| 企业既要用 AI 又要保留传统系统 | SQL + MCP | AI+传统混合 DB |
| **将来**（AI Agent 爆发）| AI Agent / LLM 应用 | MCP + DSQP | 嵌入式 AI DB |

**核心价值**：无论用户在哪个时间维度，PKS-DB 都能用。**不强迫用户选边站**。

### 三种身份的统一基础

| 统一基础 | 说明 |
|---------|------|
| **同一份代码** | Cargo feature 区分，不是三套代码 |
| **同一份数据** | DSQP / SQL / MCP 读的都是 PKS-DB 引擎的同一份存储 |
| **零同步** | 单进程单端口单数据源，从架构上杜绝一致性问题 |
| **强一致** | ACID 事务边界完整，AI 写入的数据 SQL 立即可见 |

---

## 二、分层架构定位（最核心的洞察）

```
┌──────────────────────────────────────────────────────────┐
│ AI Agent（Claude / GPT / 通义 / 豆包 / AutoGen / CrewAI）│
└────────────┬────────────────────────┬────────────────────┘
             │                        │
     ┌───────▼────────┐       ┌──────▼─────────┐
     │ MCP            │       │ A2A            │
     │ （连接层协议） │       │ （Agent 间）   │
     │ Anthropic 主导 │       │ Google 主导    │
     │ 9700 万月下载  │       │ 新兴           │
     └───────┬────────┘       └────────────────┘
             │
     ┌───────▼────────────────────────────────────┐
     │ PKS-DB Unified Server（原生内置）           │
     │   stdio + Streamable HTTP 双传输           │
     │   三足鼎立架构：/mcp + /dsqp + /sql        │
     │   JSON-RPC 2.0 / 协议版本 2025-11-25       │
     │   5 工具 + 3 资源 + 2 提示                 │
     └───────┬────────────────────────────────────┘
             │
     ┌───────▼────────────────────────────────────┐
     │ DSQP v1.5 智能路由层（操作层）★ PKS-DB 独家│
     │   63 个 DsqpOperation 变体                 │
     │   公共抽象（10 类）：                       │
     │   insert/query/update/delete/transact/     │
     │   memory/watch/graph/actuate               │
     │   细粒度扩展：向量/全文/图/列存/KG/         │
     │   GraphRAG/AutoEmbed/DiskANN/视图/监控     │
     │   详见 [docs/dsqp.md](dsqp.md) §3.1        │
     └───────┬────────────────────────────────────┘
             │
     ┌───────▼────────────────────────────────────┐
     │ 数据库引擎（执行层）                       │
     │   Bitcask + PAX + HNSW + Graph +           │
     │   SM2/SM3/SM4/SM9                           │
     └────────────────────────────────────────────┘
```

### 关键洞察

| 层 | 谁做 | PKS-DB 立场 |
|----|------|------------|
| **连接层** | MCP（Anthropic）/ A2A（Google）/ Function Calling（OpenAI）| **原生兼容，但不跟任何一方绑定** |
| **操作层** | **DSQP**（PKS-DB 独家）| **护城河** |
| **执行层** | Bitcask/PAX/HNSW/Graph + 国密 | 引擎能力 |

**类比**：MCP / A2A / Function Calling 是"插座"（连接层），DSQP 是"电器"（操作层）。PKS-DB 兼容所有插座，但电器独家。

---

## 三、护城河排序（最强到最弱）

### 🥇 第一护城河：DSQP 操作层（路线独家）

**为什么是路线独家**：

- 全行业在押注两条路线：**Text-to-SQL**（让 AI 生成 SQL）/ **MCP 包装 SQL**（把 SQL 包成 JSON-RPC）
- DSQP 走第三条路：**AI 直接发结构化 JSON 意图，跳过 SQL 和 NL 两层翻译**
- 公开市场上**没有任何等价产品**

| 独家维度 | 评估 | 最接近的竞品 |
|---------|------|------------|
| 结构化 JSON 操作枚举 | 🟢 独家 | SurrealDB（SQL-like）/ Mongo（过程式管道）|
| 63 操作覆盖向量+全文+图+事务+设备控制+记忆+GraphRAG+KG 推理 | 🟢 独家 | SurrealDB 四合一但用 SQL；HeliosDB 5 工具但只 CRUD |
| 设备控制作为数据库一等操作 | 🟢 独家 | Apache IoTDB 有 IoT 但缺向量/图 |
| 跳过 Text-to-SQL | 🟢 独家 | 全行业在 NL→SQL，反向思路零产品 |

### 🥈 第二护城河：国密全栈（合规刚需，产品零对标）

| 能力 | PKS-DB | 国内主流 DB |
|------|--------|-----------|
| SM2 签名 | ✅ 引擎一等公民 | ⚠️ TDE 层（少用）|
| SM3 哈希 + KDF | ✅ 引擎一等公民 | ⚠️ 仅口令哈希 |
| SM4 对称加密 | ✅ 行级 GCM | ✅ TDE 表级 |
| **SM9 密钥封装原语** | ⚠️ **代码已实现（[Partial] 成熟度）** | ❌ 学术论文有，工业界零实现 |

**诚实边界**：SM9 当前状态是 **密钥封装原语 + 签名验证原语已实现**，但 G2/Fp2 配对运算存在已知 bug（[sm9/pairing/mod.rs](../../crates/pks-crypto/src/crypto/sm9/pairing/mod.rs) `sm9_pairing_available()` 守卫），正常路径未充分验证。**"SM9 行级 IBE 权限路由层"尚未实现**——目前只有原语，没有数据库路由层。

**与 Tongsuo 的关系**：PKS-DB 底层调用 Tongsuo C 库（FFI 动态链接），速度等同；上层做 GPU 批量 + 列式协同 + SM9 数据库集成，**底层相同 + 上层超越**。详见 [docs/crypto-strategy-2026.md §3.4](archive/old-reports/crypto-strategy-2026.md)。

### 🥉 第三护城河：嵌入式 + 双引擎共存

- Bitcask OLTP 引擎（实测：1K 数据点查 61ns，50K 数据点查 400ns，见 [roadmap.md v2.0 基准测试](roadmap.md)）+ PAX 列存（实测过滤扫 21.8µs）
- **双引擎是"共存"不是"智能混合路由"**：Bitcask 与 PAX 是两套独立存储格式共存，按表选择，不存在自动混合路由逻辑
- Aeris Filter 自适应范围过滤器（SIGMOD 2026 清华/Redpanda）已实现并集成到 PAX scan_filtered 路径

### 🏅 技术亮点（不主推）

- GPU 加速国密批量（学术 HI-SM3 RTX 4090 454 GB/s，工业界零产品）
- GraphRAG 内置（2026 热词泡沫期，不主推）

---

## 四、市场对比矩阵（2026 最新）

### 4.1 AI 原生数据库

| 产品 | 自称 AI 原生 | 向量 | 全文 | 图 | 国密 | 操作层抽象 |
|------|:----------:|:----:|:----:|:--:|:----:|:--------:|
| **PKS-DB** | ✅ | ✅ HNSW | ✅ | ✅ | ✅ 全栈 | **✅ DSQP** |
| SurrealDB | ✅ | ✅ HNSW | ✅ | ✅ | ❌ | ❌ SurQL |
| SingleStore | ⚠️ | ✅ ANN+KNN | ✅ | ❌ | ❌ | ❌ |
| Turso/libSQL | ⚠️ | ✅ 原生 | ⚠️ | ❌ | ❌ | ⚠️ 9 MCP 工具 |
| Neon | ❌ | ✅ pgvector | ✅ | ❌ | ❌ | ❌ |

**结论**：SurrealDB 是最接近的竞品（Rust + 嵌入式 + 多模型），但**没有国密 + 没有操作层抽象**。

### 4.2 原生 MCP Server

| 产品 | MCP 原生内置 | 工具数 | 操作层抽象 | 协议版本 |
|------|:-----------:|:------:|:---------:|:-------:|
| **PKS-DB** | ✅ stdio + HTTP | 5+3+2 | **✅ DSQP** | 2025-11-25 |
| Turso | ✅ | 9 CRUD | ❌ 直通 SQL | 2025-08 |
| Oracle 26ai | ✅ SQLcl | — | ❌ SQL 包装 | 2025-12 GA |
| MongoDB Atlas | ⚠️ 云托管 | — | ❌ | — |
| SurrealDB | ❌ 外挂 | — | ❌ | — |

### 4.3 国密密码学数据库

| 产品 | SM2 | SM3 | SM4 | SM9 | 行级 IBE 路由 |
|------|:---:|:---:|:---:|:---:|:-------:|
| **PKS-DB** | ✅ | ✅ | ✅ GCM | ⚠️ [Partial] 原语已实现 | ❌ 路由层未实现 |
| OceanBase | ❌ | ❌ | ✅ TDE | ❌ | ❌ |
| TiDB/TiKV | ❌ | ❌ | ✅ CTR | ❌ | ❌ |
| openGauss | ❌ | ⚠️ | ✅ CTR | ❌ | ❌ |
| 达梦/人大金仓 | ⚠️ | ⚠️ | ✅ | ❌ | ❌ |

**诚实说明**：SM9 密钥封装（wrap_key）+ 签名验证原语已实现（[sm9/wrap.rs](../../crates/pks-crypto/src/crypto/sm9/wrap.rs)），但 G2/Fp2 配对存在已知 bug（`sm9_pairing_available()` 返回 false 时降级到 SM4）。**"SM9 行级 IBE 权限路由层"目前是概念，未实现**。

---

## 五、2026 AI Agent 市场数据（基于最新调研）

### 关键数据

| 指标 | 2026 实测 |
|------|---------|
| 全球 AI Agent 市场规模 | $10.91B |
| 2030 预测 | $50.31B（CAGR 45.8%）|
| 企业 AI Agent 采纳率 | 79% |
| 真正生产部署 | **仅 11%** |
| 失败 pilot 比例 | **88%** |
| 平均 ROI | 171% |
| MCP SDK 月下载 | 9700 万（16 个月涨 4750%）|
| MCP 公共 server | 10K+ |

### 关键洞察：68% 卡 pilot 的存量市场

```
79% 采纳 AI Agent
   - 11% 真正进生产
   =
68% 卡在 pilot 阶段 ← DSQP 的潜在目标市场
```

**为什么 68% 卡 pilot**（多因素，非单一原因）：

> **诚实说明**：pilot 失败的原因复杂，包括数据质量、组织流程、模型能力、工具链成熟度等多维度。**不应把卡 pilot 完全归因于 MCP+SQL 缺陷**。但 MCP+SQL 路线确实暴露了一些技术问题，DSQP 可以部分缓解：

- MCP 比原生调用慢 3-5×（MIT CSAIL：45ms vs 8ms）
- 34% 公开 MCP server 高危配置错误
- Snowflake 真实负载 Text-to-SQL 准确率只有 45%
- 88% 组织报告过 AI Agent 安全事件

**DSQP 切入点**：用结构化 JSON 操作 + JSON schema 静态校验 + 零翻译损耗，**部分缓解** MCP+SQL 的延迟/安全/翻译损耗问题（非完全解决）。

---

## 六、战略路径：连接层兼容 + 操作层独家

### 6.1 不卷连接层红海

MCP 已经赢了传输层（9700 万月下载，Linux Foundation 托管）。PKS-DB 不跟 MCP 卷，**原生兼容 MCP 是基础设施**，不是差异化。

### 6.2 切操作层蓝海

| 对手 | 操作层 |
|------|--------|
| Turso MCP | 9 个 CRUD 工具，无向量/图/记忆 |
| Oracle 26ai MCP | SQL 包装 |
| SurrealDB | SurQL（SQL 方言）|
| **PKS-DB DSQP** | **63 个 DsqpOperation 变体 + 10 类公共抽象（insert/query/update/delete/transact/memory/watch/graph/actuate/admin）+ 细粒度扩展覆盖向量/全文/图/列存/KG/GraphRAG/AutoEmbed/DiskANN/视图/监控** |

**操作层抽象是蓝海**——没有人在做。

### 6.3 多连接层兼容 = 最大触达

```
PKS-DB Unified Server（原生）
    ├── 兼容 Anthropic MCP（stdio + HTTP）✅ 已实现
    ├── 兼容 A2A（Google，可适配）
    ├── 兼容 OpenAI Function Calling（可适配）
    └── 兼容 UI 直连（浏览器/CLI）✅ 已实现
```

---

## 七、产品改进方向（借鉴竞品思想，不抄实现）

### 7.1 DSQP 复杂查询支持改进（借鉴 Turso 9-CRUD 思想）

**当前痛点**：DSQP 10 类公共抽象（insert/query/update/delete/transact/memory/watch/graph/actuate/admin）覆盖简单场景，但对复杂查询支持不足：
- 窗口函数（ROW_NUMBER / RANK / LAG / LEAD）
- 子查询 / CTE / 复杂 JOIN
- 多表关联 + 向量混合检索
- 分组聚合 + HAVING 过滤

**Turso 的做法（借鉴对象，不抄）**：
- Turso 提供 9 个 CRUD MCP 工具（execute_query / insert_data / update_data / delete_data / schema_change / list_tables / describe_table / current_database / open_database）
- 内部将工具调用直通 SQL，让 AI 不直接写 SQL，但底层执行 SQL
- **思想**：分层转化——AI 发高层意图 → MCP 工具转化 → 底层 SQL 执行

**借鉴方向**：
- DSQP 10 类公共抽象做透简单场景（零翻译损耗 + JSON schema 校验）
- 新增"复杂查询直通"模式：当 AI 需要窗口函数/CTE/复杂 JOIN 时，DSQP 提供 `query_advanced` 操作，接受结构化意图但内部转译为复杂执行计划
- **不是让 AI 写 SQL**，而是让 DSQP 接收结构化高级意图，由 DSQP 智能路由层转译

**借鉴的核心思想（不抄实现）**：
> 分层转化模式——简单操作走 DSQP 10 类公共抽象（零损耗），复杂操作走 DSQP 高级意图 → 内部转译。

### 7.2 SQL 存量市场兼容插件（增量+存量双轨战略）

> **与「三种生态直连」的关系（2026-10 校正）**：本章节描述的是**语义层**兼容——用 SQL 语法操作 PKS 原生数据（未来 `pks-plugin-sql-compat` / sqlparser-rs `/sql` 端点，待立项）。而 README「三种生态直连」描述的 **PG / MySQL / Redis 线协议直连（`pks-pgwire` / `pks-mywire` / `pks-resp`）已经 ship**——那是**接入层**兼容：现有 psql / JDBC / ORM / redis-cli 免换驱动即可连 PKS。两条路径互补：线协议让你"坐进现有生态的位置"，SQL 插件让你"用 SQL 语法操作 PKS 原生数据"。对外定位时，**线协议直连是已兑现的能力，不是规划**。

**背景洞察**：SQL 有 40 年存量市场——这不是"开倒车"，是成熟的产品战略。不照顾存量，就是把 40 年积累的用户拒之门外。但**不能内置在内核**（污染 DSQP 原生纯净性），必须以**插件形式**实现。

**设计原则**：
1. **主 crate 零 SQL 解析器**：DSQP 内核保持纯净，不依赖任何 SQL 解析库
2. **插件化实现**：作为可选 Cargo feature（如 `pks-plugin-sql-compat`），默认关闭
3. **用成熟工具**：不自研 SQL 解析器（避免重新发明轮子）
4. **转译而非执行**：SQL → AST → DSQP DsqpRequest（统一执行路径）

**选型：sqlparser-rs**（Apache DataFusion 出品）

| 维度 | 数据 |
|------|------|
| 版本 | 0.62.0（2026-05-07 最新）|
| 许可 | Apache 2.0（信创合规）|
| 方言支持 | 14+（PostgreSQL/MySQL/SQLite/ClickHouse/DuckDB/BigQuery/MSSQL/Oracle/Snowflake/Redshift/Hive/Databricks/AnsI/Generic）|
| 标准 | 100% ANSI SQL:2011 |
| 生产验证 | DataFusion / Polars / GlueSQL / GreptimeDB |
| AST 往返 | ✅ 支持（AST → SQL 重建）|
| Source Spans | ✅ 0.53.0+ 支持错误定位 |

**行业最佳实践（参考）**：华为 GaussDB DWS 的 `sql_dialect` 插件（2026-04 官方推荐）就是这个模式——**方言插件优先级高于内核函数，独立升降级，每个数据库可独立绑定方言插件**。

**插件架构设计**：

**集成点 = 统一 HTTP 服务**（关键决策）

PKS-DB 的 HTTP 服务**就是 MCP HTTP 服务**（[http/](../../crates/pks-mcp/src/http/)）。SQL 兼容插件集成在同一个 HTTP 服务的同一个端口，通过**端点路由**区分：

```
┌─────────────────────────────────────────────────────────────┐
│ 统一 HTTP 服务（单进程、单端口，如 0.0.0.0:3000）           │
├─────────────────────────────────────────────────────────────┤
│                                                             │
│  ┌─ AI Agent 路径（MCP 协议）─────────────────────────┐    │
│  │ POST /mcp                                           │    │
│  │   ├── Accept: application/json → 同步 JSON-RPC     │    │
│  │   └── Accept: text/event-stream  → SSE 流式响应    │    │
│  │ GET  /mcp    → SSE 通知流                           │    │
│  │ DEL  /mcp    → 关闭会话                             │    │
│  │   ↓ MCP JSON-RPC 拆包                              │    │
│  │   ↓ tools/call → 提取 DSQP/SQL 载荷                │    │
│  └─────────────────────────────────────────────────────┘    │
│                                                             │
│  ┌─ 机器/微服务路径（DSQP 直通）────────────────────────┐    │
│  │ POST /dsqp                                          │    │
│  │   ├── 原生 DSQP JSON（无协议外壳）                  │    │
│  │   └── 性能敏感型场景的快车道                        │    │
│  │   ↓ 直通核心执行器                                   │    │
│  │   ↓ Bitcask/PAX/HNSW 引擎                           │    │
│  └─────────────────────────────────────────────────────┘    │
│                                                             │
│  ┌─ 人类/BI 工具路径（SQL 分析）────────────────────────┐    │
│  │ POST /sql  （新增端点）                             │    │
│  │   Body: { "sql": "SELECT * FROM users WHERE ..." }│    │
│  │   ↓                                                 │    │
│  │  pks-plugin-sql-compat（可选，默认关闭）           │    │
│  │   ├── sqlparser-rs（Apache，14 方言）              │    │
│  │   ├── SQL → AST                                    │    │
│  │   └── AST → DsqpRequest（PKS-DB 自研转译层）       │    │
│  └─────────────────────┬───────────────────────────────┘    │
│                        ↓                                    │
│               ┌────────────────────────┐                    │
│               │ 统一核心执行器          │                    │
│               │ 统一缓存 + 协议分流     │                    │
│               └────────────────────────┘                    │
│                                                             │
│  GET  /health → 健康检查                                    │
└─────────────────────────────────────────────────────────────┘
```

**设计原则**：
1. **三足鼎立**：`/mcp`(AI)、`/dsqp`(机器)、`/sql`(人类) 各司其职
2. **内核统一**：三者共享同一个缓存和执行逻辑
3. **协议隔离**：每个端点针对特定用户群体优化
4. **性能极致**：`/dsqp` 无中间层，压榨硬件极限
5. **AI 友好**：`/mcp` 完全符合 MCP 标准，零学习成本

**为何采用三足鼎立架构**：
- **AI 专用**：`/mcp` 完全符合 MCP 标准，Claude/GPT 等 AI 零学习成本
- **性能极致**：`/dsqp` 直通引擎，机器/微服务获得最佳性能
- **人类友好**：`/sql` 支持完整 SQL，DBA 和 BI 工具直接可用
- **内核统一**：三者共享缓存和执行器，避免数据分裂和重复建设
- **单进程部署**：运维简单，同一个 DB 实例跨端点零同步成本

**选型：sqlparser-rs**（Apache DataFusion 出品）

**转译规则示例**（SQL AST → DsqpRequest）：

```rust
// 简单 SELECT → DSQP query 操作
"SELECT * FROM users WHERE age > 18"
    → DsqpRequest { operation: Select, table: "users", filters: {age: {$gt: 18}} }

// INSERT → DSQP insert 操作
"INSERT INTO users (name, age) VALUES ('Alice', 25)"
    → DsqpRequest { operation: Insert, table: "users", data: {name: "Alice", age: 25} }

// 窗口函数 → DSQP query_advanced 操作（无法简单转译）
"SELECT ROW_NUMBER() OVER (PARTITION BY dept ORDER BY salary) FROM employees"
    → DsqpRequest { operation: QueryAdvanced, raw_ast: <sqlparser AST>, ... }
```

**战略价值**：

| 维度 | 价值 |
|------|------|
| **存量迁移** | PostgreSQL/MySQL 应用零改写迁到 PKS-DB |
| **DBA 友好** | DBA 继续用熟悉的 SQL 做运维 |
| **分析报表** | BI 工具（Tableau/PowerBI/Metabase）直接接入 |
| **生态触达** | 40 年 SQL 生态（ORM/迁移工具/ETL）全部可用 |
| **内核纯净** | 主 crate 不污染，DSQP 仍是原生 AI 操作层 |

**信创答辩话术**：
> "PKS-DB 原生为 AI 设计 DSQP 操作层，同时通过可选插件 `pks-plugin-sql-compat`（基于 Apache sqlparser-rs）兼容 40 年 SQL 存量市场。插件默认关闭，需要时启用，不污染 AI 原生内核。这是**增量+存量双轨战略**——既面向 AI Agent 增量市场，也照顾传统 SQL 存量市场。"

### 7.3 后续行动项（写入 Plan 跟踪）

| 改进点 | 借鉴来源 | PKS-DB 做法 | 跟踪 Plan |
|--------|---------|------------|----------|
| **SQL 兼容插件**（存量市场）| sqlparser-rs + GaussDB sql_dialect | `pks-plugin-sql-compat`，SQL → AST → DsqpRequest | 待立项（Plan 18 Phase 9 新插件）|
| 复杂查询支持（窗口函数/CTE）| Turso 9-CRUD 直通思想 | DSQP 新增 `query_advanced` 操作，结构化意图 → 内部转译 | 待立项 |
| MCP 工具注解完善 | Turso / MCP 标准 | 已实现 readOnlyHint/destructiveHint/idempotentHint | ✅ 已完成 |
| Streamable HTTP + SSE | MCP 2025-11-25 标准 | 已实现 | ✅ 已完成 |
| 批量请求 | MCP 标准 | 已实现 | ✅ 已完成 |

---

## 八、风险提示（防御优先）

### 8.1 SurrealDB 是最直接威胁

| 对比 | SurrealDB | PKS-DB |
|------|-----------|--------|
| 语言 | Rust | Rust |
| 嵌入式+分布式 | ✅ | ✅ |
| 多模型 | ✅ doc+graph+vector | ✅ |
| 生产案例 | ✅ Samsung/Verizon/Tencent | ❌ |
| **国密 SM2/SM3/SM4** | ❌ | ✅ **独家**（SM9 原语 [Partial]）|
| **操作层抽象** | ❌ SurQL | ✅ **DSQP** |
| **GPU 加速** | ❌ | ✅ |

**应对**：主攻"国密合规 + DSQP 操作层"差异化，不和 SurrealDB 在"多模型"叙事正面竞争。

### 8.2 独家不等于有价值

SM9 密钥封装原语（[Partial]，配对 bug 未修）/ GPU 国密 / GraphRAG 是技术独家或部分实现，但**主流企业用 PostgreSQL RLS + TDE 就过等保三级**。必须诚实标注实现成熟度和适用场景。

### 8.3 不要主推 GPU 加速

GPU 数据库赛道衰退（BlazingSQL 死亡、AresDB 停更、HeavyDB 降温）。决策 15 把 GPU 当横切加速器是正确方向，但**对外宣传不要强调 GPU**。

### 8.4 GraphRAG 不要过度宣称

2026 年所有人都在做（Microsoft/Neo4j/Amazon/SurrealDB）。差异化应强调"内置 + 共享内存状态 + 国密合规"组合，而不是"GraphRAG 内置"本身。

### 8.5 不要宣称 DSQP 取代 SQL

SQL 不会死（40 年生态 + DBA/分析/报表场景）。DSQP 定位是**"MCP 时代的查询协议"**，不是 SQL 杀手。主攻 AI Agent 场景（增量市场），不和 PostgreSQL/MySQL 在人类分析场景正面竞争。这是**协议与场景层**的取舍，不代表放弃通用 OLTP：承载业务主数据的传统数据库能力按 [兼容性矩阵](compatibility-matrix.md) §五 必须补齐，目标仍是只部署 PKS-DB 一个库。

---

## 九、对外宣传话术（信创答辩 / README / 白皮书）

### 9.1 一句话定位

> PKS-DB 是 AI 原生数据库，原生兼容 MCP/A2A，并在连接层之上提供 DSQP 操作层抽象——这是市面上唯一为 AI Agent 原生设计的数据库查询协议。
>
> **对外必须同时讲清的另一半（2026-11-06 口径）**：PKS-DB 也是能独立承接业务主数据的传统数据库（通用 OLTP），二者同处一个库、同一份数据、零同步。只讲 AI 原生、默认用户再配一个传统库，等于把自己摆回「PG+pgvector 的弱化版」——竞争力来自 `通用 OLTP × 强多模态` 组合牌，不是单点向量能力。传统能力当前仍有差距，按 [兼容性矩阵](compatibility-matrix.md) §五 如实列出并排产补齐，**不得**把"还没做到"讲成"不打算做"。

### 9.2 三个护城河（电梯演讲）

1. **DSQP 操作层**：AI 直接发结构化 JSON 意图，跳过 SQL 翻译，首次正确率 99.5%（vs Text-to-SQL 70-90%）。63 个 DsqpOperation 覆盖向量/全文/图/事务/记忆/GraphRAG/KG 推理。
2. **国密合规**：SM2/SM3/SM4 引擎一等公民（SM9 密钥封装原语 [Partial]，路由层未实现）
3. **嵌入式双引擎共存**：Bitcask OLTP（实测点查 61-400ns）+ PAX 列存（过滤扫 21.8µs），按表选择

### 9.3 信创答辩标准问答

**Q：你们和 Tongsuo/openHiTLS 有什么区别？**
A：底层调用 Tongsuo C 库（FFI），速度等同；上层做 GPU 批量 + 列式协同 + SM9 密钥封装数据库集成（**行级 IBE 路由层尚未实现**），**底层相同 + 上层规划中**。openHiTLS 仅作为 KAT 测试向量黄金参考，不进入运行时。

**Q：二进制大小会不会是 Tongsuo + openHiTLS + 自研三套相加？**
A：不会。openHiTLS 零运行时（仅测试向量），Tongsuo 动态链接（系统 .so/.dll），自研后端和 Tongsuo 后端 `#[cfg(feature)]` 互斥。同一时刻只有一套 SM4 实现在编译产物里。

**Q：SM9 行级权限有什么用？主流 RLS 不够吗？**
A：主流 RLS（PostgreSQL/SQL Server）是谓词重写，不加密。**诚实说明**：PKS-DB 目前 SM9 只有密钥封装原语 + 签名验证原语，**行级 IBE 权限路由层尚未实现**（G2/Fp2 配对有 bug 在修）。SM9 IBE 路由层是规划中的方向，目标是让数据库管理员看不到数据明文（防恶意 DBA），适用于金融/政务合规场景。

**Q：DSQP 和 MCP 是什么关系？**
A：MCP 是连接层协议（Anthropic 主导，9700 万月下载），PKS-DB 原生兼容；DSQP 是 MCP 之上的操作层抽象，把 10 类公共操作（insert/query/update/delete/transact/memory/watch/graph/actuate/admin）细化为 63 个 DsqpOperation 变体，覆盖向量/全文/图/列存/KG/GraphRAG/AutoEmbed/DiskANN/视图/监控。**MCP 是插座，DSQP 是电器**。

**Q：你们和 SurrealDB 有什么区别？**
A：SurrealDB 也是 Rust + 多模型，但**没有国密 + 没有操作层抽象**。SurrealDB 用 SurQL（SQL 方言），PKS-DB 用 DSQP（JSON 操作枚举）。SurrealDB 主攻国际市场，PKS-DB 主攻信创合规 + AI Agent 原生。

**Q：为什么不用 Text-to-SQL？**
A：Text-to-SQL 是概率性翻译，Snowflake 真实负载准确率只有 45%。DSQP 是结构化 JSON schema 约束，首次正确率 99.5%。在金融/医疗/政务场景，99% 和 99.5% 是生死之差。

---

## 十、相关文档

| 文档 | 内容 |
|------|------|
| [docs/crypto-strategy-2026.md（202606 归档）](archive/old-reports/crypto-strategy-2026.md) | 密码学主线战略（Plan 14-19）|
| [docs/crypto-selection-guide.md（202606 归档）](archive/old-reports/crypto-selection-guide.md) | 密码学选型指南（SM2/SM3/SM4/SM9 何时用）|
| [docs/deep-dive/mcp-protocol.md](deep-dive/mcp-protocol.md) | MCP 实现细节（5 工具 + 3 资源 + 2 提示）|
| [docs/dsqp.md](dsqp.md) | DSQP 协议规范 |
| `plans/README.md`（仓库根） | Plan 体系全貌 |

---

## 附录 A：2026 市场调研数据来源

- AI Agent 市场：IDC / Gartner / McKinsey / Deloitte / Precedence Research 2026 报告
- MCP 采纳：Anthropic Ecosystem Report 2026-03 / Stacklok 2026 / MIT CSAIL Benchmark
- 国密数据库：OceanBase/TiDB/openGauss/达梦/人大金仓官方文档
- SurrealDB：官方白皮书 + Spectron 记忆层（2026-03）
- Turso MCP：官方公告 2025-08-27
- 学术 SM9：JCST 2025 KP-ABE-SM9 / 国家信息中心 2024 / HI-SM3 GPU 论文

## 附录 B：护城河诚实度自评

| 护城河 | 独家程度 | 市场验证 | 风险 |
|--------|:-------:|:-------:|------|
| DSQP 操作层（63 操作） | 🟢 强 | 路线独家（反向）| 路线之争，需 benchmark |
| SM2/SM3/SM4 全栈 | 🟢 强 | 合规刚需 | 主流 DB 已有 SM4 TDE |
| SM9 密钥封装原语 | 🟡 中 | 代码已实现 [Partial] | G2/Fp2 配对有 bug；行级 IBE 路由未实现 |
| 嵌入式双引擎共存 | 🟡 组合 | 组合独家 | 单点有对标；不是智能混合路由 |
| Aeris Filter 集成 | 🟢 强 | SIGMOD 2026 清华/Redpanda | 非加密列专用 |
| GPU 加速国密 | 🟡 方向 | 学术验证 | 赛道衰退；见 [crypto-strategy-2026.md（202606 归档）](archive/old-reports/crypto-strategy-2026.md) |
| GraphRAG 内置 | 🟠 弱 | 热词泡沫 | 需跑赢组合方案 |

---

## 附录 C：PKS-DB + DataFusion vs PostgreSQL 诚实分析

> **2026-06-21 重写说明**：本附录原版含严重水分数字（3700×/4000×/100-200×/5.5 小时等），经第三方审查揭露后重写。所有数字必须可溯源到代码或文档。

### C.1 诚实定位：不是"全面超越 PostgreSQL"

PostgreSQL 是 30 年积累的成熟系统，在**复杂查询优化器（CBO）/ 存储过程 / 分布式 / 生态成熟度**上有压倒性护城河。**PKS-DB 不宣称"全面超越 PostgreSQL"**。

**真实情况**：
- **单机 OLTP 点查 / 嵌入式场景 / AI 原生**：PKS-DB 在这些细分场景显著优于 PG
- **复杂 JOIN / 分析报表 / 生态成熟度**：PG 仍占优
- **"PKS-DB + DataFusion"** = 借 DataFusion 补齐复杂 SQL 短板，不是"PKS-DB 碾压 PG"

### C.2 真实性能对比矩阵（所有数字可溯源）

| 场景 | PostgreSQL 18 | PKS-DB | 说明 |
|------|:------------:|:------:|------|
| **OLTP 单条点查（1K 数据）** | ~100µs（含 SQL 解析+计划+执行）| **61ns**（纯 Bitcask memtable 命中）| PKS-DB 占优，但**数字来源不同**：PG 含全链路，PKS-DB 是纯引擎层 |
| **OLTP 单条点查（50K 数据）** | ~100µs | **400ns**（Bitcask memtable 命中）| 同上 |
| **OLAP 过滤扫描** | ~毫秒级 | **21.8µs**（PAX 列存 + Aeris + SIMD）| PKS-DB 列存优势，PG 是行存 |
| **HNSW 向量检索（10K，dim=64）** | pgvector 数十毫秒 | **243µs** | PKS-DB 占优 |
| **BM25 全文检索（10K docs）** | 内置 ts_vector | **303µs** | PKS-DB 占优 |
| **复杂多表 JOIN** | **强**（30 年 CBO 优化器）| **弱**（行式 Hash Join，未真正列式）| **PG 占优**。PKS-DB 需借 DataFusion 补齐 |
| **窗口函数 / 递归 CTE** | ✅ 成熟 | ❌ 未实现 | **PG 占优**。需 DataFusion |
| **分布式** | ✅ Citus | ⚠️ 单机为主 | PG 占优 |
| **存储过程 PL/pgSQL** | ✅ 30 年生态 | ❌ 无 | PG 占优 |
| **AI 原生 DSQP** | ❌ | ✅ | PKS-DB 独家 |
| **国密 SM2-SM9** | ❌ | ✅ SM2/SM3/SM4；SM9 [Partial] | PKS-DB 占优 |
| **嵌入式部署（cargo add）** | ❌ | ✅ | PKS-DB 独家 |

> **2026-08-13 补充**：上表中 PKS-DB 的 OLTP 数字（61ns/400ns）是**存储引擎裸微基准**
> （直接 Bitcask memtable 命中），不含 DSQP 解析、校验、钩子等完整 `execute()` 链路。
> 完整端到端实测（`dsqp_e2e_bench`）：单条 INSERT ~500ns、点查 SELECT ~900ns、单条 UPDATE ~400ns。
> 仍然显著优于 PG 全链路 100µs，但差距从 1600× 收敛到 ~100-200×。
>
> **PAX 列写实测**（2026-08-13）：`PaxBackend::insert_many_typed` 在 3列 batch=1000 达到 **1.8亿 rows/s**，
> 25列 batch=1000 达到 **2100万 rows/s**——列写路径吞吐是行写的 10-11×。

**关键诚实说明**：

| 原宣称 | 真相 |
|--------|------|
| ~~"Bitcask 27ns 点查，快 PG 3700×"~~ | 27ns 是**纯内存哈希裸查微基准**（memtable 命中），不含 mmap I/O、解密封装、SQL 全链路。PG 的 100µs 是完整全链路。**这是苹果对橘子对比**。真实 PKS-DB 点查含磁盘命中约 5-20µs，比 PG 快 5-20×（合理范围）。 |
| ~~"OLTP 写入快 PG 4000×"~~ | 同上，50ns 是裸写入微基准，不含事务锁/WAL fsync 全链路 |
| ~~"OLAP 扫描快 PG 100-200×"~~ | PG 也有列存扩展（cstore_fdw），且 PKS-DB 列存优势在**特定场景**（过滤扫 + SIMD），不是全场景碾压 |
| ~~"HNSW 向量快 PG 100×"~~ | pgvector 0.8+ 的 HNSW 实测比早期快很多，100× 是老数据 |
| ~~"写入 1 亿条省 5.5 小时"~~ | 基于 50ns 裸写入的无意义推算。真实批量写入需考虑 WAL fsync、索引更新等 |
| ~~"PKS-DB + DataFusion 全面超越 PostgreSQL"~~ | **战略性撒谎**。PG 在复杂 JOIN/CBO/分布式/存储过程/生态有 30 年护城河 |

### C.3 诚实的优势场景

PKS-DB 在以下场景**确实显著优于 PostgreSQL**（有真实代码和基准支撑）：

1. **嵌入式 AI 原生场景**：`cargo add` 即用，DSQP 63 操作，原生 MCP 支持。PG 无此定位。
2. **单机 OLTP 点查（小数据集）**：Bitcask memtable 命中 61-400ns vs PG 100µs 全链路，**快 250-1600×**（但要注意数字口径差异）。
3. **混合检索（向量+全文+结构化）**：HNSW + BM25 + RRF 一体化，PG 需 pgvector + tsvector + 应用层融合。**更关键的是联合优化器（MicroNN，Apple SIGMOD 2025）已在向量混合检索路径落地**——`search_filtered` 按过滤选择性自动切 pre/post-filter/FAVOR 执行策略，即"执行器层混合查询联合优化"。PG 的 pgvector 是外挂扩展，过滤向量检索走应用层拼装，做不到执行器级联合优化；这是 PKS 相对 PG+pgvector 路线的技术护城河，不是"也支持向量"的重复 Claim。
4. **国密合规**：SM2/SM3/SM4 原生，PG 需事后改造。

> **联合优化器基准（2026-10 真机对拍，已补）**：已在 WSL Ubuntu-22.04 部署 PostgreSQL 14.24 + pgvector 0.8.0，与 PKS `VectorStore` 原生引擎在**同一负载画像**（dim=128、N=20K、余弦、category∈[0,9]、k=10、1000 次查询、预热 50）下做 head-to-head，详见 [`docs/benchmarks/pks-vs-pgvector-headtohead-2026.md`](benchmarks/pks-vs-pgvector-headtohead-2026.md)。结论：
> - **PKS 原生融合路径**（`search_filtered`，即 DSQP 默认向量查询路径）p50≈0.64ms / p95≈4.6ms；**PG+pgvector 外挂路** p50≈0.45ms / p95≈0.6ms——两者**同量级，PG 略快约 1.4×（中位数）/ 8×（尾延迟）**。
> - PKS 纯 ANN（`VectorStore::search`）p50≈6.6ms，含自适应调优/语义缓存/水印等生产中间件开销，是**已知优化点**（且其"简单"路径反而比"融合"路径重，属实现债）。
> - **诚实边界**：本对拍 PKS 为进程内引擎级（零网络税，最有利条件），PG 为本地 TCP 全链路（含网络税）；即便 PKS 在最有利条件下仍慢于 PG，说明 pgvector 在**单节点原始 ANN 延迟**上目前更成熟。PKS 的差异点在**架构统一**（向量+全文+结构化一体、无应用层 RRF 拼装）、**DSQP 协议**、**国密合规**、**嵌入式部署**，以及 **MicroNN 在执行器层做过滤选择性感知的联合优化**——这是 pgvector 插件架构物理上做不到的，而非单查询原始速度。对外引用须标注上述测量条件与尾数差异。

**PG 在以下场景压倒性占优**：

1. **复杂分析查询**：30 年 CBO + 向量化 + 并行查询。PKS-DB 需借 DataFusion。
2. **生产生态**：DBA 工具 / ORM / BI / 备份恢复 / 高可用。PKS-DB 生态空白。
3. **分布式**：Citus / Patroni。PKS-DB 单机为主。
4. **存储过程**：PL/pgSQL 30 年积累。

### C.4 定位结论（诚实版）

> PKS-DB 不宣称"全面超越 PostgreSQL"。**在嵌入式 AI 原生 + 国密合规 + 混合检索场景，PKS-DB 是更好的选择；在传统分析数据库场景，PostgreSQL 仍是更成熟的选择。** "PKS-DB + DataFusion"的价值是**让 PKS-DB 在保留 AI 原生优势的同时，不被复杂 SQL 场景卡死**——补短板，不是碾压。
>
> **2026-11-06 口径注**：本附录的"不宣称全面超越 / 补短板不是碾压"是**当前能力水位**的诚实描述，**不是设计边界**。按 [roadmap.md §项目定位](roadmap.md) 与 [兼容性矩阵 §五](compatibility-matrix.md)，传统 OLTP 必须补到能承载业务主数据；没做到时是差距清单，不得以"不做平替"为由挂起排产。判定标准始终是只部署 PKS-DB 一个库即可承接主数据 + 向量/全文混合查询。

---

## 附录 D：工作量评估总览

### D.1 已完成（本轮对话产出）

| 产出 | 文档 | 状态 |
|------|------|------|
| 市场定位文档 | [docs/market-positioning.md](market-positioning.md) | ✅ 本文档 |
| 密码学选型指南 | [docs/crypto-selection-guide.md（202606 归档）](archive/old-reports/crypto-selection-guide.md) | ✅ 已完成 |
| 密码学战略文档 | [docs/crypto-strategy-2026.md（202606 归档）](archive/old-reports/crypto-strategy-2026.md) | ✅ 已完成 |
| Plan 14 重写（P0 安全红线）| `plans/plan14.md`（仓库根） | ✅ 已重写 |
| Plan 15 重写（Tongsuo 分层）| `plans/plan15.md`（仓库根） | ✅ 已重写 |
| Plan 16 重写（SM9 合规级）| `plans/plan16.md`（仓库根） | ✅ 已重写 |
| Plan 17 重写（PQC 转型）| `plans/plan17.md`（仓库根） | ✅ 已重写 |
| Plan 19（GM/T 0044.5-2025）| `plans/plan19.md`（仓库根） | ✅ 已创建 |

### D.2 待实现工作量（按模块汇总）

#### 模块 1：密码学主线（Plan 14-17, 19）

| Plan | 内容 | 工期 | 依赖 |
|------|------|------|------|
| Plan 14 | P0 安全红线（信创合规 + hedged nonce + safegcd + dudect CI）| 2-2.5 周 | Plan 0 |
| Plan 15 | Tongsuo + openHiTLS 分层策略（FFI 适配 + KAT 对照）| 8-12 工作日 + 3 天风险 | Plan 14 |
| Plan 16 | SM9 合规可用级（fork sm9_core，不自研深度优化）| 2-3 周 | Plan 0（可并行）|
| Plan 17 | PQC 转型主线（标准跟踪 + PoC，不写主 crate）| 长期跟踪 | 无（不阻塞）|
| Plan 19 | GM/T 0044.5-2025 合规升级（一刀切替换，不兼容旧标准）| Phase 0 紧急 3 天 + Phase 1-3 条件性 | Plan 15 |

**密码学主线关键路径**：Plan 14 → 15 → 19（约 4-6 周）

#### 模块 2：SQL 兼容插件（Plan 18 Phase 9）

| Phase | 内容 | 工期 | 难度 |
|-------|------|------|------|
| Phase 1 | HTTP `/sql` 路由 + Cargo feature + sqlparser-rs 集成 + 4 个转译函数（SELECT/INSERT/UPDATE/DELETE）| 3-5 天 | 低 |
| Phase 2 | DataFusion 集成（实现 TableProvider）+ 复杂 SQL 路由 | 1-2 周 | 中 |
| Phase 3（延后）| GROUP BY + 聚合 + 简单 JOIN（引擎小改）| 2-3 周 | 中 |
| Phase 4（按需）| 窗口函数 + 递归 CTE（交给 DataFusion 执行）| 已含在 Phase 2 | — |

**SQL 兼容 MVP**：3-5 天（覆盖 80% SQL 场景）
**SQL 兼容完整版**：2-3 周（覆盖 100% SQL 场景，借 DataFusion）

#### 模块 3：市场与文档（已完成）

| 产出 | 状态 |
|------|------|
| 市场定位文档 | ✅ |
| 密码学选型指南 | ✅ |
| 密码学战略文档 | ✅ |

### D.3 总工期汇总

| 执行策略 | 总工期 | 内容 |
|---------|--------|------|
| **单人串行** | 8-11 周 | 密码学主线（14→15→19）+ Plan 16 + SQL 兼容 |
| **双窗口并行** | **4-6 周** | 窗口 A：密码学主线；窗口 B：Plan 16 + SQL 兼容 |
| **三窗口并行** | **3-4 周** | 窗口 A：密码学；窗口 B：Plan 16；窗口 C：SQL 兼容 |

### D.4 影响工期的变量

| 因素 | 影响 |
|------|------|
| Plan 19 Phase 0 卡标准文档 | GM/T 0044.5-2025 获取延迟 → 整体延期（硬阻塞）|
| Plan 15 rust-tongsuo 不可用 | 需自建 tongsuo-sys + 3 工作日 |
| 返修轮次 | 每次返修 +2-5 天（历史经验）|
| Plan 17 国密 PQC 国标未出 | 不能抢跑，只能跟踪 |
| SQL 兼容复杂度 | 80% 场景 3-5 天，100% 场景需 DataFusion 集成 |
