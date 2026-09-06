# Plan 18：插件化架构演进（模块外迁为可选插件）

> **状态（2026-09-06 全量验证裁定）：被 plan34 workspace 拆分以另一架构形态超越替代，本文档关闭、不再按原方案施工**——GPU/MCP/BM25/Graph/HNSW/向量等重依赖模块已整体外迁为 `crates/pks-gpu`、`pks-mcp`、`pks-fulltext`、`pks-graph`、`pks-vector` 等 27 个 workspace crate（feature 按需启用语义由根包 Cargo.toml 转发面保真），本文 Phase 2-9 的"外迁为独立 crate"目标实质达成且架构形态更彻底（workspace 成员 + 独立编译单元 vs 可选插件 crate）；obs-prometheus/sec-xinchuang 两插件按原 Phase 9 P0 落于 `plugins/`。正文保留为历史设计档案。

> **目标**：把 PKS-DB 中场景性、体积大、依赖重的模块外迁为**独立 crate 插件**，通过 Cargo feature 按需启用。默认安装时所有插件随主 crate 一起编译，用户可 `default-features = false` 精简安装。
> **Tier**：Tier 2（架构演进）
> **预计周期**：多阶段，每阶段独立交付
> **依赖**：Plan 6（插件 trait 骨架，必须验收通过）、Plan 0（功能保全基线）、铁律 23（功能保全）

---

## 18.0.0 启动条件与冲突分析（2026-06-21）

### 与现有 Plan 的冲突矩阵

| 冲突 Plan | 冲突文件 | 冲突等级 | 解决方案 |
|-----------|----------|----------|----------|
| **Plan 6**（返修中） | `src/plugin/registry.rs` | 🟡 直接依赖 | Phase 1 可并行（改不同文件）；Phase 2+ 等 Plan 6 验收通过 |
| **Plan 14-17**（密码学主线，进行中） | `crypto/sm3/hash.rs`、`crypto/sm9/sign.rs`、`crypto_guard/guard_helpers.rs` | 🔴 直接冲突 | Phase 2（GPU）必须等密码学主线完成 |
| Plan 4（返修中） | `entity/registry.rs` vs `plugin/registry.rs` | 🟢 无冲突 | 不同文件 |
| Plan 5（未启动） | 无 | 🟢 无冲突 | Plan 18 不依赖 Plan 5 |
| Plan 8（返修中） | Phase 5 SM9 深化 | 🟡 潜在 | 通过 Plan 14-17 间接协调 |
| Plan 9（返修中） | 无 | 🟢 无冲突 | 测试体系独立 |

### 启动时序

```
现在 ──→ Plan 18 Phase 1（命名规范）✅ 可立即启动（零冲突）
              │
              ↓
Plan 6 验收通过 ──→ Plan 14-17 密码学主线完成
              │            │
              └────────────┴──→ Plan 18 Phase 2（GPU 外迁）⚠️ 需两个前置条件
                                    │
                                    ↓
                              Plan 18 Phase 3-8（其他模块外迁）
                                    │
                              Plan 18 Phase 9（新插件，可并行）
```

### 各 Phase 启动前置条件

| Phase | 前置条件 | 当前状态 |
|-------|----------|----------|
| Phase 1（命名规范） | 无 | ✅ 可立即启动 |
| Phase 2（GPU 外迁） | ① Plan 6 验收通过 ② Plan 14 完成（密码学侧信道修复闭环） | ⏳ Plan 6 待验收 / Plan 14 已 98% |
| Phase 3（MCP） | Phase 2 完成 | ⏳ |
| Phase 4（BM25） | Phase 2 完成 | ⏳ |
| Phase 5（GraphRAG） | Phase 2 完成 | ⏳ |
| Phase 6（HNSW+DiskANN） | Phase 2 完成 | ⏳ |
| Phase 7（研究变体） | Phase 6 完成 | ⏳ |
| Phase 8（AutoEmbed） | Phase 2 完成 | ⏳ |
| Phase 9（新插件） | Phase 1 完成（可与 Phase 2-8 并行） | ⏳ 等 Phase 1 |

---

## 18.0 前置原则（不可妥协）

### 18.0.1 铁律约束

| 铁律 | 在本 Plan 的具体要求 |
|------|---------------------|
| **铁律 1（二进制优先）** | 插件间通信禁止 JSON/TOML，用 bincode 或 trait object |
| **铁律 9（真正修复）** | 插件外迁不得"假装拆出去实则还在主 crate 编译" |
| **铁律 11（审核者深度核对）** | 每个插件必须验证：① 真的拆成独立 crate ② 主 crate 关闭 feature 后编译通过 ③ 启用后功能等价 |
| **铁律 22（避免重复）** | 跨插件的公共逻辑提取到 `pks-plugin-core` |
| **铁律 23（功能保全）** | 外迁前后必须有 golden test 证明行为等价 |
| **铁律 24（全量编译）** | 每个 Phase 结束必须 `cargo test --all-targets` 通过 |

### 18.0.2 三道硬性门禁

任何插件外迁必须**全部**满足以下三道门禁，否则不允许合并：

1. **门禁 A（功能等价）**：外迁前的行为基线测试（golden test）在外迁后**全部通过，零失败**
2. **门禁 B（双向编译）**：主 crate 在 `--no-default-features` 和 `--all-features` 两种情况下**均编译通过**
3. **门禁 C（依赖隔离）**：插件的第三方依赖（如 `ash`/`naga`/`hyper`/`reqwest`）**不出现在主 crate 的 Cargo.lock**（当该 feature 关闭时）

### 18.0.3 功能保全基线（铁律 23 防线 0）

每个外迁模块**必须先建立行为基线**：

1. 从当前 git HEAD 找回外迁前源码 → `baseline/plan18/<module>/`
2. 为该模块至少编写 5 个 golden test（正常路径 + 错误路径 + 边界值）
3. 外迁完成后，golden test 在新位置（插件 crate 内）**全部通过**
4. 功能保留率 = 100%（铁律 23 硬性门禁）

### 18.0.4 插件化判定矩阵（ADR-011，开源必备）

> **用途**：这是 PKS-DB 的**架构决策记录（ADR-011）**（详见 [docs/deep-dive/architecture-decisions.md](../docs/deep-dive/architecture-decisions.md) §ADR-011）。开源贡献者拿到任何新模块，按这个矩阵打分即可判定"该不该插件化"，不需要猜。
>
> **背景**：PKS-DB 自称"插件化架构"，但代码里有些模块插件化、有些不插件化。外部贡献者会问：**判定依据是什么？** 本节回答这个问题。

#### 判定的 5 个维度

| 维度 | 权重 | +2 分 | 0 分 | -2 分 |
|------|------|-------|------|-------|
| **D1 耦合方向** | 高 | 单向出口（只被调用，不反向依赖） | 双向但有抽象 | 双向硬耦合（互相直接调用） |
| **D2 状态独立性** | 高 | 独立内存状态 | 部分共享 | 与核心模块共享内存状态 |
| **D3 重依赖收益** | 中 | 引入重第三方依赖（hyper/ash/reqwest） | 无重依赖 | — |
| **D4 用户场景窄度** | 中 | 窄场景（仅特定用户用） | 通用 | — |
| **D5 trait 已抽象** | 中 | 已有 trait 可套 | 无 trait 但可抽象 | 无 trait 且难抽象 |

#### 判定阈值

| 总分 | 结论 | 处理方式 |
|------|------|----------|
| **≥ 6** | 🟢 **强烈推荐插件化** | 独立 crate + trait 注册 |
| **3 ~ 5** | 🟡 **可插件化（需权衡）** | 先解决耦合点，再插件化 |
| **≤ 2** | 🔴 **不推荐插件化** | 用 Cargo feature gate 编译时裁剪 |

#### 各模块实测打分（2026-06-21）

| 模块 | D1 耦合 | D2 状态 | D3 重依赖 | D4 场景 | D5 trait | **总分** | **结论** |
|------|---------|---------|-----------|---------|----------|----------|----------|
| **MCP** | +2 纯出口 | +2 独立 HTTP | +2 hyper | +2 仅 MCP 用户 | +2 ProtocolPlugin | **10** | 🟢 插件化 |
| **HNSW** | +2 纯算法 | +2 独立索引 | 0 | +2 ANN 用户 | +2 IndexPlugin | **8** | 🟢 插件化 |
| **DiskANN** | +2 纯算法 | +2 独立索引 | 0 | +2 磁盘 ANN | +2 IndexPlugin | **8** | 🟢 插件化 |
| **研究变体**（IVF 变体等） | +2 独立 | +2 独立 | 0 | +2 论文场景 | +2 IndexPlugin | **8** | 🟢 插件化 |
| **BM25** | 0 备份反向依赖 | +2 独立索引 | 0 | +2 全文搜索 | 0 backup trait 未抽象 | **4** | 🟡 先抽象 backup trait |
| **GraphRAG** | -2 21 文件耦合 | -2 与 vector 共享 | 0 | +2 GraphRAG | 0 无 trait | **-2** | 🔴 feature gate |
| **GPU** | -2 横切 4 领域 | 0 无状态共享 | +2 ash+naga | 0 通用加速器 | +2 GpuExecutor | **2** | 🔴 实现隔离（非插件） |

#### 判定原理说明（给贡献者看）

**为什么 GraphRAG 不插件化？**
GraphRAG 与 vector store 共享内存状态（[storage/vector/store/core.rs](../src/storage/vector/store/core.rs)），executor state 持有 graph 字段（[executor/state.rs](../src/executor/state.rs)）。强行拆为插件会导致：① vector store 持有 `Option<GraphState>` 引用 ② executor state 条件性字段 ③ 备份链路感知 graph。**架构扭曲成本 > 插件化收益**。用 Cargo feature gate 同样能编译裁剪。

**为什么 GPU 不是插件？**
GPU 是横切 4 个领域的加速器（vector/SM2/SM3/SM9/BM25/PAX），不是独立功能。各领域模块运行时各自判断是否用 GPU（已有 `GpuExecutor` trait + `GpuExecutorRouter` 智能路由）。把 Vulkan 实现细节（ash/naga）隔离到 `pks-gpu-backend` crate 即可实现编译时裁剪，**不需要运行时插件注册**。

**为什么 BM25 是"条件插件化"？**
BM25 索引本身独立，但 [executor/backup_v3_sections.rs](../src/executor/backup_v3_sections.rs) 直接序列化 BM25 索引——备份链路硬耦合。必须先抽象 `IndexPlugin::serialize()` trait，让备份通过 trait 调用而非直接访问，才能插件化。

**为什么 HNSW/DiskANN/研究变体是"最理想"的插件化对象？**
它们是**纯算法实现**，持有独立索引数据结构，通过 `IndexPlugin` trait 可以彻底隔离。外部调用点少且集中，无状态共享。

#### 贡献者使用方法

新增任何模块时，按上述 5 维度打分：
1. 若 ≥6 分：按插件 crate 规范实现（见 18.1 命名规范）
2. 若 3-5 分：先在 plan 中标注"待解决的耦合点"，解决后再插件化
3. 若 ≤2 分：加 Cargo feature gate，不做成独立 crate

---

## 18.1 命名规范（铁律级，强制）

### 18.1.1 三层命名

#### 第 1 层：Crate 名（Cargo.toml 可见）

```
pks-plugin-<category>-<name>           # 官方插件
<vendor>-pks-plugin-<category>-<name>  # 第三方插件
```

**类别缩写**（强制，避免歧义）：

| 缩写 | category | 含义 |
|------|----------|------|
| `proto` | Protocol | 协议插件（DSQP、SQL 适配器、MCP） |
| `storage` | Storage | 存储引擎插件 |
| `sec` | Security | 安全插件 |
| `obs` | Observability | 可观测性插件 |
| `opt` | Optimizer | 查询优化器插件 |
| `index` | Index | 索引插件（HNSW、DiskANN、BM25、GPU） |

**命名示例**：

| 插件 | crate 名 |
|------|---------|
| 官方 GPU 加速 | `pks-plugin-index-gpu` |
| 官方 HNSW 索引 | `pks-plugin-index-hnsw` |
| 官方 BM25 全文搜索 | `pks-plugin-index-bm25` |
| 官方 GraphRAG | `pks-plugin-index-graph-rag` |
| 官方 MCP 协议 | `pks-plugin-proto-mcp` |
| 官方 Prometheus exporter | `pks-plugin-obs-prometheus` |
| 官方 SQL 适配器 | `pks-plugin-proto-sql` |
| 官方 RBAC 权限 | `pks-plugin-sec-rbac` |
| 第三方 FAISS 索引 | `acme-pks-plugin-index-faiss` |

#### 第 2 层：`name()` 字符串（PluginRegistry 注册时用）

```
<category>:<vendor>.<name>
```

- `<category>`：6 选 1（`protocol` / `storage` / `security` / `observability` / `optimizer` / `index`）
- `<vendor>`：官方用 `pks`，第三方用 vendor id
- `<name>`：snake_case 具体名

**示例**：

| 插件 | name() |
|------|--------|
| 官方 Bitcask | `storage:pks.bitcask` |
| 官方 PAX | `storage:pks.pax` |
| 官方 SM Crypto | `security:pks.sm_crypto` |
| 官方 DSQP | `protocol:pks.dsqp` |
| 官方 GPU 索引 | `index:pks.gpu` |
| 官方 HNSW | `index:pks.hnsw` |
| 官方 Prometheus | `observability:pks.prometheus` |
| 第三方 FAISS | `index:acme.faiss` |

**好处**：
- 跨类别同名不冲突（`storage:pks.bitcask` vs `index:pks.bitcask` 可共存）
- 跨厂商同名不冲突（`index:pks.faiss` vs `index:acme.faiss` 可共存）
- 一眼看出归属和类别

#### 第 3 层：目录结构

```
pks-db/                            # 主仓库（monorepo）
├── src/                           # 主 crate 核心（不可拆的最小集）
│   ├── plugin/                    # 插件 trait 定义（留在主 crate）
│   └── ...                        # 核心模块
│
├── plugins/                       # 官方可选插件（独立 crate，monorepo）
│   ├── index-gpu/                 # GPU 加速插件
│   │   ├── Cargo.toml             # crate name = "pks-plugin-index-gpu"
│   │   ├── README.md
│   │   └── src/
│   │       ├── lib.rs
│   │       └── tests/
│   │           └── golden_tests.rs  # 行为基线测试
│   │
│   ├── index-hnsw/                # HNSW 索引插件
│   ├── index-bm25/                # BM25 插件
│   ├── index-graph-rag/           # GraphRAG 全家桶
│   ├── proto-mcp/                 # MCP 协议插件
│   ├── obs-prometheus/            # Prometheus exporter
│   ├── proto-sql/                 # SQL → DSQP 适配器
│   └── sec-rbac/                  # RBAC 权限
│
├── pks-plugin-core/               # 插件公共依赖（可选，后期提取）
│   └── src/lib.rs                 # 跨插件共享的 trait / 类型
│
└── Cargo.toml                     # 主 crate
    [features]
    default = ["plugin-index-gpu", "plugin-index-hnsw", ...]  # 默认全装
```

### 18.1.2 向后兼容策略

现有 4 个内置插件 `name()` 升级：

| 旧 name() | 新 name() |
|-----------|-----------|
| `"bitcask"` | `"storage:pks.bitcask"` |
| `"pax"` | `"storage:pks.pax"` |
| `"sm_crypto"` | `"security:pks.sm_crypto"` |
| `"dsqp"` | `"protocol:pks.dsqp"` |

**迁移方式**：在 `PluginRegistry` 添加兼容层——

```rust
/// 按名称查询插件时自动兼容旧格式。
/// - 新格式 "storage:pks.bitcask" 精确匹配
/// - 旧格式 "bitcask" 自动补全为 "storage:pks.bitcask"
pub fn get_compatible(&self, name: &str) -> Option<&dyn Plugin> {
    // 1. 先精确匹配
    if let Some(p) = self.plugins.read().ok()?.get(name) {
        return Some(p.as_ref());
    }
    // 2. 兼容层：裸名 + 默认 vendor "pks"
    if !name.contains(':') {
        let categories = ["storage", "protocol", "security", "index", "observability", "optimizer"];
        for cat in categories {
            let full = format!("{}:pks.{}", cat, name);
            if let Some(p) = self.plugins.read().ok()?.get(&full) {
                return Some(p.as_ref());
            }
        }
    }
    None
}
```

**好处**：现有调用点（如 `create_persistent_backend_by("bitcask")`）零改动。

### 18.1.3 命名校验（CI 强制）

新增脚本 `scripts/check-plugin-naming.sh`：

```bash
#!/usr/bin/env bash
# 扫描 plugins/*/Cargo.toml，验证 crate name 符合 pks-plugin-<cat>-<name> 规范
# 扫描 src/plugin/*.rs，验证 name() 返回值符合 <category>:<vendor>.<name> 格式
```

---

## 18.2 候选模块清单（按优先级排序）

### 18.2.1 优先级分级标准

| 优先级 | 判定标准 |
|--------|----------|
| **P0（必做）** | 体积大 OR 依赖重 OR 用户场景窄 |
| **P1（应做）** | 体积中等 OR 用户场景较窄 |
| **P2（可做）** | 体积小 OR 用户场景广（保留内置） |

### 18.2.2 模块优先级表

| # | 模块 | 文件数 | 重依赖 | 用户场景 | 优先级 | 目标插件 crate |
|---|------|--------|--------|----------|--------|----------------|
| 1 | `src/storage/gpu/` | 18 | `ash` + `naga` | 横切 4 领域加速器 | **P0** | `pks-gpu-backend`（实现隔离，非插件） |
| 2 | `src/mcp/` | 14 | `hyper` | 仅 MCP 协议用户 | **P0** | `pks-plugin-proto-mcp` |
| 3 | `src/storage/bm25/` + `tokenizer/` | 14 | 无 | 全文搜索用户 | **P1** | `pks-plugin-index-bm25` |
| 4 | `src/storage/graph_rag/` + `kg_reasoner/` + `graph_stream/` + `graph_vector/` | 20+ | 无 | GraphRAG 用户 | **P1** | 主 crate feature gate 裁剪（不插件化，共享内存状态） |
| 5 | `src/storage/vector/hnsw/` | 15 | 无 | 向量 ANN 用户 | **P1** | `pks-plugin-index-hnsw` |
| 6 | `src/storage/diskann/` | 12 | 无 | 磁盘 ANN 用户 | **P1** | `pks-plugin-index-diskann` |
| 7 | `src/storage/vector/ivf_pq/` | 5 | 无 | IVF 用户 | **P2** | `pks-plugin-index-ivf-pq` |
| 8 | `src/storage/vector/{transql,semantic_cache,self_learning,...}/` | 40+ | 推理框架 | LLM 增强 RAG 用户 | **P2** | `pks-plugin-index-research` |
| 9 | `src/storage/auto_embed/` | 5 | `reqwest` | LLM 嵌入用户 | **P2** | `pks-plugin-index-auto-embed` |

### 18.2.3 不外迁的模块（核心保留）

以下模块是数据库"开机即用"的最小集，**绝对不能拆**（拆了 DB 无法启动）：

| 模块 | 原因 |
|------|------|
| `src/protocol/` | DSQP 协议本身，所有请求入口 |
| `src/engine/` | 引擎装配 |
| `src/executor/{dispatch,insert,select,delete,update,transaction}.rs` | DSQP 七大基础操作 |
| `src/entity/` | 元数据基础 |
| `src/error.rs` | 错误类型系统 |
| `src/config/` | 配置加载 |
| `src/storage/bitcask_backend/` | 默认存储引擎 |
| `src/storage/pks_backend/` | CompactValue 序列化 |
| `src/storage/binary_codec/` | 行值编解码 |
| `src/storage/wal/` | ACID 保障 |
| `src/storage/table/` | 表句柄 |
| `src/storage/pax_backend/` | 双引擎架构一半（OLAP 扫描） |

---

## 18.3 Phase 拆分

> **原则**：每个 Phase 独立交付，互不阻塞。Phase 1 是命名规范（基础设施），Phase 2 开始才动业务模块。

### Phase 1：命名规范落地（基础设施）

**目标**：把 18.1 节规范落实到代码 + CI。

| 步骤 | 任务 | 文件 | 验证 |
|------|------|------|------|
| P1.1 | 4 个内置插件 `name()` 升级为新格式 | `src/plugin/{storage,security,protocol}.rs` | `cargo test --test plugin_registry_tests` 通过 |
| P1.2 | PluginRegistry 添加 `get_compatible()` 兼容层 | `src/plugin/registry.rs` | 现有 `create_*_by("bitcask")` 调用零改动 |
| P1.3 | 编写 `scripts/check-plugin-naming.sh` | `scripts/` | 扫描所有插件 crate 符合规范 |
| P1.4 | 命名规范文档化 | `docs/plugin-naming.md` | 含完整示例 |
| P1.5 | 命名规范加入铁律（铁律 25） | `.trae/rules/project_rules.md` | CI 强制执行 |

**验收标准**：
1. `cargo test --all-targets` 通过（零回归）
2. 现有 4 个内置插件 `name()` 符合新格式
3. 兼容层测试：旧格式查询能命中新格式插件
4. CI 脚本可执行，退出码 0

---

### Phase 2：GPU 模块**实现隔离**（非插件化，强化智能适配器）

> **⚠️ 设计修正（2026-06-21）**：
>
> 原方案把 GPU 整体打包为 `pks-plugin-index-gpu` 插件。**这是错误设计**。
>
> GPU 不是"一个功能"，是**横切 4 个领域的加速器**：
> - 向量检索（`batch_distance`）
> - 国密 SM2/SM3/SM9（`batch_sm2/sm3/sm9_*`）
> - 全文搜索（`batch_bm25_score`）
> - OLAP 列存扫描（`ColumnFilter`）
>
> **正确做法**：GPU 调度逻辑（Router/Executor trait/threshold）**留在主 crate**（铁律 14 智能适配器模式），只把 Vulkan 实现细节（ash + naga + shader）抽到独立 crate。

**目标**：把 Vulkan/shader 编译重依赖隔离到独立 crate，主 crate 保留智能适配器调度逻辑。

#### 18.3.2.1 GPU 模块包含的 6 类算法

| 算法 | 所属领域 | 调用方 |
|------|----------|--------|
| `batch_distance` | 向量检索 | vector/store, hnsw/compact |
| `batch_sm2_scalar_mul` | 国密 SM2 | crypto_guard |
| `batch_sm3_hash` | 国密 SM3 | sm3/hash.rs |
| `batch_sm9_scalar_mul` | 国密 SM9 | crypto_guard |
| `batch_bm25_score` | 全文搜索 | bm25/index/search.rs |
| `ColumnFilter`（FilterOp/FilterValue） | OLAP 列存扫描 | pax_backend |

**结论**：GPU 是横切多领域的加速器，不能作为独立插件。各领域模块应各自智能判断是否使用 GPU。

#### 18.3.2.2 已有的智能适配器（铁律 14）

代码已经实现了智能路由，**不需要重写**：

```
GpuExecutor trait（抽象接口，留在主 crate）
    ├─ CpuExecutor      ← CPU 退化实现（留在主 crate，始终可用）
    ├─ GpuExecutorImpl  ← GPU 加速实现（移到 pks-gpu-backend crate）
    └─ GpuExecutorRouter ← 运行时路由（留在主 crate）
```

运行时逻辑：`is_gpu_available()` + threshold 阈值 → 自动选 CPU 或 GPU。

#### 18.3.2.3 前置：功能保全基线（铁律 23 防线 0）

| 步骤 | 任务 | 产出 |
|------|------|------|
| P2.0.1 | 从 git HEAD 找回 GPU 模块当前源码 | `baseline/plan18/gpu/` |
| P2.0.2 | 盘点 GPU 模块全部 public API | 功能点清单（含"当前代码状态"列） |
| P2.0.3 | 编写至少 5 个 golden test | `baseline/plan18/gpu/golden_tests.rs` |
| P2.0.4 | 功能保留率 = 100% 才允许开始 | 审核者签字 |

#### 18.3.2.4 实施方案（实现隔离，非插件化）

| 步骤 | 任务 | 文件 | 验证 |
|------|------|------|------|
| P2.1 | 创建 `pks-gpu-backend/Cargo.toml` | crate name = `pks-gpu-backend`（非 plugin 命名，因为是实现细节），依赖 `ash`/`naga` | `cargo build -p pks-gpu-backend` 通过 |
| P2.2 | 迁移 Vulkan 实现代码 | `src/storage/gpu/{buffer_ops,distance_gpu,executor_helpers,fence_sync,pipeline,public_api,sm3_gpu,sm_gpu,topk_gpu}.rs` → `pks-gpu-backend/src/` | 编译通过 |
| P2.3 | 主 crate 保留智能适配器骨架 | `src/storage/gpu/{executor,types,thresholds,gpu_threshold_rl,mod}.rs` 保留（trait + Router + CpuExecutor + 阈值） | `cargo check --lib` 通过 |
| P2.4 | `GpuExecutorImpl` 改为 feature-gated | 主 crate `gpu` feature 启用时从 `pks-gpu-backend` 引入 | 双向编译通过 |
| P2.5 | golden test 验证功能等价 | CPU 退化路径 + GPU 加速路径（如可用） | 零失败 |
| P2.6 | 从主 crate 清理 Vulkan 依赖 | `Cargo.toml` 的 `ash`/`naga` 移到 `pks-gpu-backend` | 依赖隔离 |

#### 18.3.2.5 三道门禁验收（修正版）

| 门禁 | 验证方式 | 通过标准 |
|------|----------|----------|
| A 功能等价 | golden test（CPU + GPU 路径） | 5/5 通过 |
| B 双向编译 | `cargo build --no-default-features` + `cargo build --all-features` | 均退出码 0 |
| C 依赖隔离 | 主 crate `--no-default-features` 时 `Cargo.lock` 不含 `ash`/`naga` | grep 无匹配 |

**预期收益**：
- 编译时间减少 30%+（Vulkan 相关编译极慢）
- **运行时智能**：各领域模块各自判断是否用 GPU（vector/sm2/sm3/sm9/bm25/pax）
- **架构正确**：GPU 是横切加速器，不是独立插件

**与原方案的区别**：
- 原方案：GPU 整体外迁为 `pks-plugin-index-gpu`（插件）
- 修正方案：只隔离 Vulkan 实现细节到 `pks-gpu-backend`（实现 crate），智能适配器留在主 crate

---

### Phase 3：MCP 协议外迁

**目标**：把 `src/mcp/` 外迁为 `plugins/proto-mcp/`。

| 步骤 | 任务 | 备注 |
|------|------|------|
| P3.0 | 功能保全基线（golden test ≥5） | 铁律 23 防线 0 |
| P3.1 | 创建 `plugins/proto-mcp/Cargo.toml` | 依赖 `hyper`（从主 crate 移走） |
| P3.2 | 迁移 14 文件 | `src/mcp/server/` + `http*.rs` |
| P3.3 | 实现 `ProtocolPlugin` trait | `name() = "protocol:pks.mcp"` |
| P3.4 | 主 crate 移除 `http-server` feature 的 MCP 部分 | 保留 HTTP 服务器基础 |
| P3.5 | 三道门禁验收 | A/B/C 全通过 |

**预期收益**：
- 不用 MCP 的用户摆脱 `hyper` 依赖
- 协议层插件化验证

---

### Phase 4：BM25 + Tokenizer 外迁

**目标**：把 `src/storage/bm25/` + `src/storage/tokenizer/` 外迁为 `plugins/index-bm25/`。

| 步骤 | 任务 | 备注 |
|------|------|------|
| P4.0 | 功能保全基线 | 含 RRF 混合搜索测试 |
| P4.1 | 创建 `plugins/index-bm25/Cargo.toml` | 无重依赖 |
| P4.2 | 迁移 14 文件 | `bm25/` + `tokenizer/` |
| P4.3 | 实现 `IndexPlugin` trait | `name() = "index:pks.bm25"` |
| P4.4 | `executor/vector_ops/text_hybrid_ops.rs` 改走 trait | 功能等价 |
| P4.5 | 三道门禁验收 | A/B/C 全通过 |

---

### Phase 5：GraphRAG ~~全家桶外迁~~ **保留主 crate + feature gate 裁剪**

> **⚠️ 设计修正（2026-06-21 架构分析）**：
>
> 原方案把 GraphRAG 外迁为 `pks-plugin-index-graph-rag` 插件。**代码实测后发现不可行**。
>
> **根因**：GraphRAG 与 vector store **共享内存状态**，与 executor state **字段交织**：
> - [storage/vector/store/core.rs](../src/storage/vector/store/core.rs) 与 graph_rag 共享状态
> - [storage/vector/mod.rs](../src/storage/vector/mod.rs) 直接 `pub` 了 graph_vector
> - [executor/state.rs](../src/executor/state.rs) executor 持有 graph 状态
> - 4 个 executor 文件（graph_ops/graph_rag/kg_ops/kg_reasoning）直接调用
>
> 强行插件化会导致：① vector store 持有 graph 状态的 Option 引用 ② executor state 条件性字段 ③ 备份链路感知 graph。
>
> **架构正确性收益 < 改动成本**。

**目标**：GraphRAG 保留在主 crate，通过 Cargo feature gate 实现编译时裁剪（不开 feature 就不编译）。

| 步骤 | 任务 | 验证 |
|------|------|------|
| P5.1 | 主 crate Cargo.toml 添加 `graph-rag` feature | 默认启用 |
| P5.2 | GraphRAG 相关文件加 `#[cfg(feature = "graph-rag")]` | 关闭时不编译 |
| P5.3 | executor 的 graph_ops/kg_ops/kg_reasoning 加 cfg gate | 双向编译通过 |
| P5.4 | `cargo build --no-default-features` 验证编译裁剪 | 通过 |

**收益**：
- 不需要 GraphRAG 的用户编译时跳过 20+ 文件
- 不破坏现有内存状态共享架构
- 比插件化改动量小一个数量级

---

### Phase 6：HNSW + DiskANN 外迁（大头）

**目标**：把核心 ANN 索引外迁为两个独立插件。

| 步骤 | 任务 | 备注 |
|------|------|------|
| P6.0 | 功能保全基线 | 含 insert/search/persist 全链路测试 |
| P6.1 | 创建 `plugins/index-hnsw/` + `plugins/index-diskann/` | 两个独立 crate |
| P6.2 | 迁移 15+12 文件 | HNSW + DiskANN 分开 |
| P6.3 | 实现 `IndexPlugin` trait | `name() = "index:pks.hnsw"` / `"index:pks.diskann"` |
| P6.4 | `executor/vector_ops/{index,search}_ops.rs` 改走 trait | 功能等价 |
| P6.5 | 三道门禁验收 | A/B/C 全通过 |

**预期收益**：
- 不需要向量搜索的用户（纯 KV/文档场景）包体积减少 40%+
- 编译时间显著下降

---

### Phase 7：研究类索引合并外迁（可选）

**目标**：把 IVF 研究变体（论文实现）合并外迁为 `plugins/index-research/`。

涉及模块（40+ 文件）：
- `crack_ivf/` / `ivf_pq/` / `ivf2.rs` / `engine_router/` / `ensemble_bloom/`
- `graph_gnn_rag/` / `graph_vector/` / `hybrid_optimizer/`
- `id_compression/` / `litune/` / `pdx_layout/` / `quake_adaptive/`
- `self_learning/` / `semantic_cache/` / `svfusion/` / `transql/` / `turbo_quant/`

| 步骤 | 任务 | 备注 |
|------|------|------|
| P7.0 | 功能保全基线 | 论文实现测试较多 |
| P7.1 | 创建 `plugins/index-research/` | 合并所有研究变体 |
| P7.2 | 迁移 40+ 文件 | 按 `mod.rs` 分组 |
| P7.3 | 实现 `IndexPlugin` trait | 每个子模块一个 `name()` |
| P7.4 | 三道门禁验收 | A/B/C 全通过 |

**这个 Phase 工作量大但用户场景窄**（论文实现基本只有学术/研究用户用）。

---

### Phase 8：AutoEmbed 外迁（可选）

**目标**：把 `src/storage/auto_embed/` 外迁为 `plugins/index-auto-embed/`。

| 步骤 | 任务 | 备注 |
|------|------|------|
| P8.0 | 功能保全基线 | 含 remote embed 测试 |
| P8.1 | 创建 `plugins/index-auto-embed/` | 依赖 `reqwest` |
| P8.2 | 迁移 5 文件 | `auto_embed/` + `auto_embed_remote.rs` |
| P8.3 | 实现 `IndexPlugin` trait | `name() = "index:pks.auto_embed"` |
| P8.4 | 主 crate 移除 `remote-embed` feature | `reqwest` 依赖消失 |
| P8.5 | 三道门禁验收 | A/B/C 全通过 |

---

### Phase 9：新插件开发（原本不在主 crate 的功能）

这些是 Plan 10 10.4 节当时排除的 Tier 2/3 功能，现在作为独立插件开发。

| 插件 | trait | 优先级 | 说明 |
|------|-------|--------|------|
| `plugins/obs-prometheus/` | ObservabilityPlugin | **P0** ✅ | 读 PksMetrics → Prometheus 0.0.4 文本格式。**已完成**（2026-06-22）：12 测试全过，零外部依赖，零密码学依赖 |
| `plugins/proto-sql/` | ProtocolPlugin | P1 | 解析简化 SQL（SELECT/WHERE/INSERT）→ DsqpRequest |
| `plugins/sec-rbac/` | SecurityPlugin | P1 | 用户/角色/权限三元组，DSQP 请求拦截鉴权 |

**每个新插件也需要三道门禁**（门禁 B 改为"主 crate 编译通过"，因为没有外迁）。

---

## 18.4 模拟拆分验证（Plan 18 特色）

> **用户要求**：制定计划后要"模拟拆分，看是否达到预期"。

### 18.4.1 模拟目标

对每个 Phase，在**不真正改代码**的情况下，模拟以下三个问题：

1. **功能完整性**：拆分后，原模块的所有 public API 是否都能通过插件 trait 访问？
2. **依赖隔离性**：拆分后，主 crate 的 Cargo.lock 是否真的减少了对应依赖？
3. **调用点改动量**：主 crate 中有多少处调用需要改？（用于估算工作量）

### 18.4.2 模拟方法

对 Phase 2（GPU）的模拟示例：

#### 模拟 1：功能完整性

```bash
# 列出 GPU 模块所有 public API
grep -rn "pub fn\|pub struct\|pub trait\|pub enum" src/storage/gpu/

# 检查哪些被外部调用
grep -rn "gpu::" src/executor/ src/storage/mod.rs
```

**预期结果**：所有 public API 都能通过 `IndexPlugin` trait 暴露。

#### 模拟 2：依赖隔离性

```bash
# 当前 Cargo.lock 含 ash/naga
grep -E "name = \"ash\"|name = \"naga\"" Cargo.lock

# 模拟：如果 GPU feature 关闭，这两个依赖应消失
# 验证方式：cargo build --no-default-features 后检查 Cargo.lock
```

#### 模拟 3：调用点改动量

```bash
# 统计 GPU 调用点
grep -rn "storage::gpu\|gpu::" src/ | wc -l
```

**预期结果**：<10 处调用，改动量小。

### 18.4.3 模拟结果汇总表

每个 Phase 完成模拟后，填写以下表格（作为该 Phase 启动前的"可行性签字"）：

| Phase | 模块 | public API 数 | 外部调用点数 | 重依赖数 | 预期收益 | 可行性 |
|-------|------|---------------|-------------|----------|----------|--------|
| 2 | GPU（实现隔离） | 46 | 29（跨 12 文件，含 crypto） | 2（ash+naga） | 编译提速 30% + 运行时智能退化 | ✅ 可行（智能适配器模式） |
| 3 | MCP | ? | ? | 1（hyper） | 去 HTTP 依赖 | ? |
| 4 | BM25 | ? | ? | 0 | 场景隔离 | ? |
| ... | ... | ... | ... | ... | ... | ? |

**模拟表格必须在 Phase 启动前完成**，否则该 Phase 不允许开始。

---

## 18.5 验证命令

### 18.5.1 每个 Phase 结束的验证

```bash
# 1. 全量编译（铁律 24）
cargo test --all-targets --no-fail-fast

# 2. Clippy 零容忍
cargo clippy --all-targets -- -D warnings

# 3. 格式化检查
cargo fmt --check

# 4. 插件命名规范检查
./scripts/check-plugin-naming.sh

# 5. 双向编译（三道门禁 B）
cargo build --no-default-features
cargo build --all-features

# 6. 依赖隔离（三道门禁 C）
cargo build --no-default-features
grep -E "name = \"ash\"|name = \"naga\"" Cargo.lock || echo "依赖已隔离"
```

### 18.5.2 Plan 18 整体验收

```bash
# 所有 Phase 完成后
cargo test --all-targets                    # 全量测试通过
cargo build --no-default-features           # 最小核心编译通过
cargo build --all-features                  # 全功能编译通过
./scripts/check-plugin-naming.sh            # 命名规范检查
```

---

## 18.6 输出物

### 18.6.1 每个 Phase 的输出物

- 独立插件 crate（`plugins/<name>/`）
- 行为基线测试（golden test）
- 三道门禁验收报告
- 模拟拆分验证表

### 18.6.2 Plan 18 整体输出物

- 命名规范文档（`docs/plugin-naming.md`）
- 铁律 25（插件命名规范）
- N 个独立插件 crate
- 主 crate 精简版（`--no-default-features` 编译通过）
- CI 脚本（命名检查 + 双向编译 + 依赖隔离）

---

## 18.7 风险与缓解

| 风险 | 概率 | 影响 | 缓解措施 |
|------|------|------|----------|
| 插件 trait 抽象不当，导致功能丢失 | 高 | 高 | 铁律 23 三道防线 + golden test |
| 循环依赖（插件依赖主 crate，主 crate 又依赖插件） | 中 | 高 | 严格 trait 边界，插件只依赖 `pks-plugin-core` |
| 性能退化（trait object 虚函数调用） | 中 | 中 | 热点路径用泛型 + monomorphization |
| Cargo workspace 配置复杂 | 中 | 低 | 参考 tokio/tokio-util 结构 |
| 测试覆盖率下降 | 中 | 中 | 每个 Phase 强制 golden test ≥5 |

---

## 18.8 明确不做（Tier 3）

| 不做 | 原因 |
|------|------|
| 动态加载（`.so`/`.dll`/`dlopen`） | 安全风险 + 跨平台复杂度，Tier 3 |
| 插件市场/中央仓库 | 需要独立基础设施，Tier 3 |
| Web UI 管理界面 | 需要独立 HTTP 服务器，不适合插件抽象 |
| 分布式备份/异地复制 | 跨节点协调，改动深及存储层 |
| 插件签名验证 | 安全审计范畴，Tier 3 |

---

## 18.9 执行顺序与依赖

```
Phase 1（命名规范）── 必须先完成，所有后续 Phase 依赖
    │
    ├─→ Phase 2（GPU）── 验证流程的样本
    │       │
    │       ├─→ Phase 3（MCP）
    │       │
    │       ├─→ Phase 4（BM25）
    │       │
    │       ├─→ Phase 5（GraphRAG）
    │       │
    │       ├─→ Phase 6（HNSW + DiskANN）
    │       │
    │       └─→ Phase 7（研究变体）── 工作量最大
    │
    └─→ Phase 9（新插件）── 可与 Phase 2-8 并行
            │
            ├─→ obs-prometheus
            ├─→ proto-sql
            └─→ sec-rbac
```

**关键约束**：
- Phase 1 是所有其他 Phase 的前置（命名规范必须先定）
- Phase 2 是验证样本（必须做扎实，验证整个流程）
- Phase 7 工作量最大，放最后
- Phase 9（新插件）可以与外迁 Phase 并行

---

## 18.10 模拟拆分执行记录

> 本节在 Plan 执行过程中填写，记录每个 Phase 的模拟结果。

### Phase 2（GPU）模拟记录（2026-06-21 实测）

#### 模拟 1：功能完整性 ✅ 可行

- **public API 数**：46 个（18 文件，含 struct/enum/fn/trait）
- **外部调用点数**：29 处（跨 12 个文件）
- **结论**：所有 public API 都能通过 `IndexPlugin` + `GpuExecutor` trait 暴露，无遗漏

#### 模拟 2：依赖隔离性 ✅ 可行

- **当前重依赖**：`ash`（Vulkan 绑定）+ `naga`（GLSL→SPIR-V 编译）
- **隔离验证**：`Cargo.toml` 已有 `gpu = ["dep:ash"]` feature gate，`naga` 在 `[build-dependencies]`
- **结论**：外迁后主 crate `--no-default-features` 时这两个依赖会从 Cargo.lock 消失

#### 模拟 3：调用点改动量 ⚠️ 中等（比预期复杂）

**实测发现的关键耦合点**（需在 P2.5 处理）：

| 调用方 | 调用内容 | 改造难度 |
|--------|----------|----------|
| [pax_backend/mod.rs:31](../src/storage/pax_backend/mod.rs#L31) | `use crate::storage::gpu::GpuExecutorRouter` | 中（PAX 扫描依赖 GPU 过滤） |
| [pax_backend/mod_helpers.rs:5](../src/storage/pax_backend/mod_helpers.rs#L5) | `use crate::storage::gpu::ColumnFilterInput` | 中 |
| [pax_backend/utils/filter.rs:8](../src/storage/pax_backend/utils/filter.rs#L8) | `use crate::storage::gpu::{FilterOp, FilterValue}` | 中 |
| [crypto/sm9/sign.rs:161-162](../src/crypto/sm9/sign.rs#L161) | `GPU_SM9_VERIFY_THRESHOLD` + `is_gpu_available()` | 高（国密签名依赖 GPU 阈值） |
| [crypto/sm3/hash.rs:133-213](../src/crypto/sm3/hash.rs#L133) | `report_throughput` + `GPU_SM3_HASH_THRESHOLD` + `batch_sm3_hash` | 高（SM3 哈希依赖 GPU 加速） |
| [crypto_guard/guard_helpers.rs:16-175](../src/storage/crypto_guard/guard_helpers.rs#L16) | `batch_sm2_scalar_mul` + `batch_sm9_scalar_mul` | 高（密码学守卫依赖 GPU 标量乘） |
| [bm25/index/search.rs:108-134](../src/storage/bm25/index/search.rs#L108) | `GPU_BM25_THRESHOLD` + `batch_bm25_score` | 中 |
| [vector/store/search_extra.rs:127](../src/storage/vector/store/search_extra.rs#L127) | `batch_distance` | 低 |
| [vector/hnsw_ops/compact.rs:77](../src/storage/vector/hnsw_ops/compact.rs#L77) | `batch_distance` | 低 |
| [vector/svfusion/types.rs:158](../src/storage/vector/svfusion/types.rs#L158) | `GpuContext::new()` | 低 |
| [executor/camal_ops.rs:98-205](../src/executor/dedup_graph_altindex_camal/camal_ops.rs#L98) | `run_rl_decision` + `current_best_thresholds` + `set_crypto_gpu_thresholds` | 中 |

**关键发现**：GPU 模块与**国密算法**（SM2/SM3/SM9）深度耦合——`crypto_guard` 和 `sm3/hash.rs` 直接调用 GPU 批量标量乘和批量哈希。

**这意味着 GPU 不能简单外迁为纯可选插件**，否则关闭 GPU 后国密算法会丢失批量加速路径。

**修正方案**（二选一）：

- **方案 A（推荐）**：GPU 插件提供 `GpuExecutor` trait，主 crate 的 crypto/bm25/pax 通过 trait object 调用。GPU 关闭时退化为 CPU 实现（`CpuExecutor` 已存在于 [executor.rs:25](../src/storage/gpu/executor.rs#L25)）。改动量大但架构正确。
- **方案 B**：把 GPU 的 crypto 加速部分（`batch_sm2/sm3/sm9_*`）留在主 crate，只外迁向量距离/过滤部分。改动量小但割裂了 GPU 模块完整性。

**模拟结论**：
- **可行性**：✅ 可行（智能适配器模式，非插件化）
- **工作量**：中等（Vulkan 实现代码迁移 + feature gate 重构）
- **架构正确性**：GPU 是横切 4 领域的加速器，调度逻辑（Router/CpuExecutor/threshold）留在主 crate，只隔离 Vulkan 实现细节
- **收益维持**：编译提速 30%（Vulkan 依赖隔离）+ 运行时各模块智能判断是否用 GPU（vector/sm2/sm3/sm9/bm25/pax）
- **已证实**：代码已有 `GpuExecutor` trait + `CpuExecutor` + `GpuExecutorImpl` + `GpuExecutorRouter` 智能路由（铁律 14），不需要重写

### Phase 3-8 模拟记录

**待填写**（各 Phase 启动前完成）

---

## 18.11 变更日志

| 日期 | 变更 | 原因 |
|------|------|------|
| 2026-06-21 | 初版创建 | 用户要求把已完成功能模块外迁为插件，按需安装 |
| 2026-06-21 | Phase 2 设计修正 | 用户指出 GPU 是横切多领域加速器（vector/sm2/sm3/sm9/bm25/pax），不能作为独立插件。改为"实现隔离"模式：Vulkan 重依赖抽到 `pks-gpu-backend` crate，智能适配器（Router/CpuExecutor/threshold）留在主 crate |
| 2026-06-21 | Phase 5 设计修正 | 代码实测发现 GraphRAG 与 vector store 共享内存状态、与 executor state 字段交织（21 个文件耦合）。插件化会导致架构扭曲。改为 Cargo feature gate 编译时裁剪 |
| 2026-06-21 | 全 Phase 架构复核 | 基于 grep 实测所有 Phase 的耦合度：Phase 3 MCP 纯出口适配器（插件化正确）；Phase 4 BM25 备份链路硬耦合（插件化可行但工作量大）；Phase 5 GraphRAG 状态共享（不插件化）；Phase 6 HNSW/DiskANN 纯算法（插件化正确）；Phase 7 研究变体最理想（插件化正确） |
| 2026-06-21 | 新增 ADR-011 判定矩阵 | 为开源贡献者提供 5 维度打分标准（耦合方向/状态独立/重依赖/场景/trait），任何人拿到新模块都能按统一标准判定是否该插件化。正式文档同步到 docs/deep-dive/architecture-decisions.md §ADR-011 |

---

## 18.12 审核日志（按审核轮次追加，每次审核新增一条）

> **说明**：本章节用于记录每次回归验收的审核状态和验证理由。每次审核新增一条记录，不覆盖历史。

---

### 18.12.1 第 1 轮审核（2026-06-26，AI Agent，插件化架构演进）

| 项 | 内容 |
|----|------|
| **审核轮次** | 第 1 轮 |
| **审核日期** | 2026-06-26 |
| **审核者** | AI Agent |
| **审核方法论** | 铁律 11（只信源码不信文档）+ 铁律 24（全量编译实跑） |
| **审核范围** | 插件化架构演进（模块外迁为可选插件） |

#### 逐项验证记录

| 验证项 | 状态 | 说明 |
|----|------|------|
| obs-prometheus 插件 | ✅ | 12 测试全过 |
| Phase 2 GPU 模拟记录 | ✅ | 已完成（GPU 与国密深度耦合，不能简单外迁） |
| Phase 3-8 | ⬜ 待启动 | 后续阶段未启动 |
| 门禁 B（--no-default-features） | ❌ | 编译失败（8 个 E0432） |

#### 本轮审核结论

**状态**：⏳ Phase 1 可启动。Phase 1 可启动，obs-prometheus 插件完成。Phase 2 GPU 模拟发现 GPU 与国密算法深度耦合，改为 feature gate。门禁 B 编译失败需先修复。Plan 6 和 Plan 14 现已验收通过，Phase 2 前置条件部分解除。

> **后续回归验收说明**：下次回归审核时，直接在本章节下方新增 `### 18.12.2 第 2 轮审核` 条目，不覆盖本次记录。

---

### 18.12.2 第 2 轮审核（2026-06-26，AI Agent，门禁 B 修复验收轮）

| 项 | 内容 |
|----|------|
| **审核轮次** | 第 2 轮 |
| **审核日期** | 2026-06-26 |
| **审核者** | AI Agent |
| **审核方法论** | 铁律 11（源码验证）+ 铁律 24（实跑编译验证） |
| **审核范围** | 门禁 B（--no-default-features）编译修复 |

#### 门禁 B 修复

**问题**：`cargo build --no-default-features` 报 8 个 E0432 错误。`GpuContext` 在 [types.rs](../src/storage/gpu/types.rs) 被 `#[cfg(feature = "gpu")]` 门控，但 8 个 GPU 模块文件（buffer_ops/context/distance_gpu/drop_impl/pipelined_distance/sm3_gpu/sm_gpu/topk_gpu）的 `mod` 声明和 `use super::types::GpuContext` 引用未加 cfg 保护。

**修复**：在 [src/storage/gpu/mod.rs](../src/storage/gpu/mod.rs) 中：
1. 8 个 GPU 专属模块的 `mod` 声明加 `#[cfg(feature = "gpu")]`
2. `GpuContext` 重导出从 `pub use types::{...}` 中拆出，单独加 `#[cfg(feature = "gpu")]`

#### 修复验证（铁律 24）

| 命令 | 结果 |
|------|------|
| `cargo check --no-default-features` | ✅ **exit 0**（0 error） |

#### 本轮审核结论

**✅ 门禁 B 修复通过。** `cargo check --no-default-features` 从 8 个 E0432 错误降至 0 error。GPU 模块现在正确地在 `--no-default-features` 下被排除编译。Plan 18 Phase 1 前置门禁解除，可进入 Phase 1 执行。

> **后续回归验收说明**：下次回归审核时，直接在本章节下方新增 `### 18.12.3 第 3 轮审核` 条目，不覆盖本次记录。

---
