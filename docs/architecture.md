# 架构设计

## 核心问题

PKS-DB 是一个 **AI 原生嵌入式数据库**，需要同时满足：

1. **零部署**：嵌入式，不需要独立进程
2. **AI Agent 友好**：JSON 协议（DSQP），不用拼 SQL
3. **混合检索**：文本 + 向量 + 结构化，一个查询全覆盖
4. **信创合规**：SM4-GCM 国密加密

面对这些问题，我们选择**五层存储架构**。

## 五层架构

```
┌─────────────────────────────────────────────────┐
│  L5  DSQP Protocol  — 9 个 MCP 暴露操作，智能路由到 65+ 内部实现  │
├─────────────────────────────────────────────────┤
│  L4  Features       — Agent Memory / CRDT / Saga │
├─────────────────────────────────────────────────┤
│  L3  Search Engine  — BM25 + HNSW + RRF 混合     │
├─────────────────────────────────────────────────┤
│  L2  Index Layer    — Bloom / Zone Map / B-Tree   │
├─────────────────────────────────────────────────┤
│  L1  Storage Engine — Bitcask KV + WAL            │
└─────────────────────────────────────────────────┘
```

### L1 — Storage Engine（存储引擎）

**选择**: Bitcask（日志结构合并存储）—— 自研实现

**自研改进**：
- **真正的 Group Commit**：区别于 emdb 的 Group 退化为 OnEachFlush
- **Region-ready 分区架构**：支持水平扩展
- **ArcSwap 无锁 mmap 读取**：提升并发读取性能
- **VLog 分离**：大值数据写入独立文件

**为什么选它**：
- 追加写入，写性能极高
- Key-Value 模型，简单可靠
- WAL 保证崩溃恢复
- 适合 AI Agent 高频写入场景
- 模块化设计，易于维护和扩展

**模块结构**：
- `engine/mod.rs` — 核心结构体和通用方法
- `engine/insert.rs` — 写入操作
- `engine/get.rs` — 查询操作  
- `engine/scan.rs` — 扫描操作
- `engine/delete.rs` — 删除操作
- `engine/direct_scan.rs` — DirectIndex 扫描
- `engine/namespace_mgmt.rs` — 命名空间管理

**不选什么**：B-Tree 原地更新（写放大严重）、LSM-Tree（compaction 开销大）。

### L2 — Index Layer（索引层）

**组件**：
- **Bloom Filter**：快速判断 key 是否不存在（假阳性 <3%）
- **Zone Map**：列级 min/max 统计，快速跳过不相关数据
- **B-Tree Secondary Index**：字段级精确索引

**为什么三层索引**：不同查询模式需要不同索引策略。AI Agent 查询不可预测，多层索引保证覆盖。

### L3 — Search Engine（检索引擎）

**组件**：
- **BM25**：全文检索（支持中文分词）
- **HNSW**：向量相似度检索（Hierarchical Navigable Small World）
- **RRF**：混合融合（Reciprocal Rank Fusion）

**论文支撑**：
- HNSW (Malkov & Yashunin, 2016)
- BM25L (Lv & Zhai, 2011)
- RRF (Cormack et al., SIGIR'09)

### L4 — Features（高级功能）

| 功能 | 论文/来源 | 用途 |
|:---|:---|:---|
| Agent Memory | MemGPT (ICLR'24) | AI Agent 短期/长期记忆 |
| CRDT | ICLP'26 | 多副本无冲突合并 |
| Saga | Garcia-Molina (1987) | 跨表事务编排 |
| Pipeline | — | 多步骤工作流 |
| Sandbox | — | 操作白名单 + 表级权限 |
| TTL | — | 数据自动过期 |
| Adaptive Cache | LITune (SIGMOD'25) | 智能缓存淘汰 |
| Learned Index | LAI (SIGMOD'25) | 自适应索引推荐 |

### L5 — DSQP Protocol（查询协议）

**9 个 MCP 暴露的操作**，智能路由到 65+ 内部实现：

| 分类 | MCP 操作 | 内部路由目标（示例） |
|:---|:---|---|
| 核心 | query, insert, update, delete | Select / Insert / Update / Delete / DropTable |
| 事务 | transact | Saga / Pipeline / Begin / Commit / Rollback |
| AI 记忆 | memory | Remember / Recall / Forget |
| 实时 | watch | Observe / Subscribe |
| 知识图谱 | graph | KgAddTriple / KgQuery / GraphAddEdge / GraphRAG* |
| 受控 | actuate | Actuate |

**设计原则**：
- JSON 格式，AI Agent 可直接构造
- MCP 暴露 9 个高层操作，内部智能路由到最优实现
- 协议层验证 + 沙箱防护，防止注入攻击

## 存储格式

```
Bitcask 记录格式：
┌──────────┬────────┬──────────┬─────────┬────────┐
│ checksum │ key_len│ value_len│  key    │ value  │
│  4 bytes │ 4 bytes│  4 bytes │ N bytes │ N bytes│
└──────────┴────────┴──────────┴─────────┴────────┘

Value 内部格式（带 tag 字节）：
┌─────┬──────────────────────────────┐
│ tag │        JSON payload          │
│ 1B  │         N bytes              │
└─────┴──────────────────────────────┘
tag bit 7 (0x80) = 已加密
tag bit 6 (0x40) = 有 TTL
```
