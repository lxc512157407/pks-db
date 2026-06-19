# Plan 4：全局静态变量治�?
> **目标**：将 27 �?`once_cell::sync::Lazy` 全局静态变量迁移到 `DsqpExecutor` 实例树，实现多实例和测试隔离�?>
> **实际审计**�?026-06-19）：`src/` 下共发现 **72 �?* `static` 声明，分布在 **34 个文�?*（远超原标称 27 个）。Plan 4 范围需重新核定�?> **Tier**：Tier 1（当前必须做�?> **预计周期**�? �?
---

## 4.1 可并行关�?
| 关系 | Plan |
|------|------|
| **可与�?Plan 并行执行** | Plan 7（代码质量）、Plan 8 中的文档修正（P0.x�?|
| **依赖�?Plan 完成后才能开�?* | Plan 5（架构正交化）、Plan 6（插件化�?|
| **�?Plan 依赖的前�?Plan** | Plan 1（配置系统） |

---

## 4.2 步骤清单

### Phase 2：迁移全局静态到 DsqpExecutor

| 步骤 | 任务 | 文件 | 状�?| 完成日期 |
|------|------|------|------|----------|
| S4.1 | Phase 2 准备：`DsqpExecutor` 新增实例字段 + 访问�?| `src/executor/state.rs` | �?| 2026-06-19 |
| S4.2 | 迁移 `VECTOR_STORES` �?`DsqpExecutor` | `src/executor/state.rs` | �?| 2026-06-19 |
| S4.3 | 迁移 `TEXT_INDEXES` �?`DsqpExecutor` | `src/executor/state.rs` | �?| 2026-06-19 |
| S4.4 | 迁移 `DEDUP_INDEXES` �?`DsqpExecutor` | `src/executor/state.rs` | �?| 2026-06-19 |
| S4.5 | 迁移 `GRAPH_INDEXES` �?`DsqpExecutor` | `src/executor/state.rs` | �?| 2026-06-19 |
| S4.6 | 迁移 `ALT_INDEXES` �?`DsqpExecutor` | `src/executor/state.rs` | �?| 2026-06-19 |
| S4.7 | 迁移 `CAMAL_TUNERS` �?`DsqpExecutor` | `src/executor/state.rs` | �?| 2026-06-19 |
| S4.8 | 迁移 `IDEMPOTENCY_CACHE` �?`DsqpExecutor` | `src/executor/state.rs` | �?| 2026-06-19 |
| S4.9 | 迁移 `INDEX_REBUILD_LOCK` �?`DsqpExecutor` | `src/executor/state.rs` | �?| 2026-06-19 |
| S4.10 | 迁移 `KG_GRAPHS` �?`DsqpExecutor` | `src/executor/state.rs` | �?| 2026-06-19 |
| S4.11 | 迁移 `GRAPH_RAG_ENGINES` �?`DsqpExecutor` | `src/executor/state.rs` | �?| 2026-06-19 |
| S4.12 | 迁移 `COLUMNAR_TABLES` �?`DsqpExecutor` | `src/executor/state.rs` | �?| 2026-06-19 |
| S4.13 | 迁移 `EMBED_MANAGER` �?`DsqpExecutor` | `src/executor/state.rs` | �?| 2026-06-19 |
| S4.14 | 迁移 `EMBED_CONFIG` �?`DsqpExecutor` | `src/executor/state.rs` | �?| 2026-06-19 |
| S4.15 | 迁移 `TXN_START_TIMES` �?`DsqpExecutor` | `src/executor/state.rs` | �?| 2026-06-19 |
| S4.16 | 迁移 `QUERY_PREDICTOR` �?`DsqpExecutor` | `src/storage/bm25/` | �?| (Tier 2，冻�? |
| S4.17 | Phase 2 完整性测试：`cargo test --lib` 全通过 | �?| �?| 2026-06-19 |

### Phase 3：学习状态独�?
| 步骤 | 任务 | 文件 | 状�?| 完成日期 |
|------|------|------|------|----------|
| S4.18 | 定义 `TableLearningState` 结构�?| `src/executor/learning.rs` | �?| |
| S4.19 | �?`VectorStore` 提取 `SelfLearningEngine` | `src/storage/vector/` | �?| |
| S4.20 | �?`VectorStore` 提取 `GPTuner` | `src/storage/vector/` | �?| |
| S4.21 | �?`VectorStore` 提取 `SmartCacheManager` | `src/storage/vector/` | �?| |
| S4.22 | �?`VectorStore` 提取 `SemanticCacheOptimizer` | `src/storage/vector/` | �?| |
| S4.23 | Phase 3 测试：学习状态独立管�?| `tests/` | �?| |

### Phase 3：学习状态独�?
| 步骤 | 任务 | 文件 | 状�?| 完成日期 |
|------|------|------|------|----------|
| S4.18 | 定义 `TableLearningState` 结构�?| `src/executor/learning.rs` | �?| 2026-06-19 |
| S4.19 | 迁移 `TRANSQL_ENGINE` 到实�?| `src/executor/vector_ops/search_ops.rs` | �?| 2026-06-19 |
| S4.20 | 迁移 `WORKLOAD_TUNER` 到实�?| `src/executor/vector_ops/search_ops.rs` | �?| 2026-06-19 |
| S4.21 | SmartCacheManager 迁移（Tier 2 冻结�?| �?| ⏸️ | 冻结 |
| S4.22 | SemanticCacheOptimizer 迁移（Tier 2 冻结�?| �?| ⏸️ | 冻结 |
| S4.23 | Phase 3 完整性测�?| �?| �?| 2026-06-19 |

### Phase 4：C ABI 多实例化

| 步骤 | 任务 | 文件 | 状�?| 完成日期 |
|------|------|------|------|----------|
| S4.24 | C ABI 改为 db handle 模式 | `src/ffi.rs` / `src/lib.rs` | �?| 2026-06-19 |
| S4.25 | �?API 保留为单实例 wrapper（向后兼容） | `src/lib.rs` | �?| 2026-06-19 |
| S4.26 | 全量测试 | �?| �?| 2026-06-19 |

### 返修任务（S4.27-S4.31 �?2026-06-19 验收发现�?
架构审核�?026-06-19）结论：**DsqpExecutor 实例化的核心架构工作正确完成**（[search_ops.rs](file:///f:/datachain/pks-db/src/executor/vector_ops/search_ops.rs) 编译版本已使�?`self.transql_engine()`/`self.workload_tuner()`）。但以下 5 项返修未完成，阻�?Plan 4 验收通过�?
| 步骤 | 任务 | 文件 | 优先�?| 状�?| 说明 |
|------|------|------|--------|------|------|
| S4.27 | 创建多实例隔离测�?`tests/multi_instance_tests.rs` | `tests/multi_instance_tests.rs` | **P0 阻断** | �?| 4.6.3 强制项。当前文�?*根本不存�?*，迁移有效性无证据 |
| S4.28 | 删除 4 个死代码文件（铁�?10/16�?| `src/executor/vector_ops/search_ops_{new,final,trimmed,temp}.rs` | **P0 阻断** | �?| mod.rs 未引用，不参与编译；其中 `search_ops_new.rs` 241 行含 GBK 乱码注释（铁�?21�?|
| S4.29 | 执行 4.6.5 全量 static 审计 | 本文�?+ 代码注释 | **P1** | �?| 列出 src/ 下全�?static/Lazy，分类（白名�?Plan 4/Plan 5-6），每处给处置决�?|
| S4.30 | 修正 4.6.1 �?S4.25 �?`GLOBAL_DB` 矛盾 | 本文�?| **P1** | �?| 4.6.1 要求 0 �?vs S4.25 保留�?wrapper；需统一口径（推荐：4.6.1 改为"允许保留 1 �?C ABI 兼容用途且必须标注注释"�?|
| S4.31 | 白名�?static �?`// STATIC_OK: <理由>` 注释 | `src/` 各白名单文件 | **P2** | �?| 4.6.1 要求白名单项必须标注理由，当前全部缺�?|

#### S4.27 实现规范（执行者必须遵守）

**背景**：DsqpExecutor 的实例化�?Plan 4 的核心价值。没有多实例隔离测试，就无法证明迁移真的生效（容易像 `search_ops_new.rs` 那样写了实例字段但实际还在用 static）�?
**测试场景**（必须覆盖）�?
```rust
// tests/multi_instance_tests.rs
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use std::sync::Arc;

/// 核心隔离测试：实�?A 写入，实�?B 查不�?#[test]
fn two_instances_are_isolated() {
    // Arrange �?两个独立实例（独立内存后端）
    let storage_a: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory().unwrap());
    let storage_b: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory().unwrap());
    let exec_a = DsqpExecutor::new(storage_a);
    let exec_b = DsqpExecutor::new(storage_b);

    // Act �?实例 A 插入数据
    let insert_req = DsqpRequest { /* 插入一条向�?*/ };
    let resp_a = exec_a.execute(&insert_req).unwrap();
    assert!(resp_a.error.is_none(), "实例 A 插入应成�?);

    // 实例 B 查询同一张表
    let search_req = DsqpRequest { /* 向量搜索 */ };
    let resp_b = exec_b.execute(&search_req).unwrap();

    // Assert �?实例 B 不应看到实例 A 的数�?    assert_eq!(resp_b.total, Some(0), "实例 B 应查不到实例 A 的数据（隔离性）");
    // 反向验证：实�?A 能查�?    let resp_a2 = exec_a.execute(&search_req).unwrap();
    assert!(resp_a2.total.unwrap_or(0) > 0, "实例 A 应能查到自己的数�?);
}

/// 学习状态隔离：TransQL 引擎�?RL 反馈不串实例
#[test]
fn learning_state_does_not_leak_between_instances() {
    // 实例 A �?N 次查询让 RL 累积参数
    // 实例 B �?transql_engine() 应为初始状态（params �?A 不同�?}

/// 并发安全�? 线程并行�?data race
#[test]
fn concurrent_instances_no_data_race() {
    // spawn 8 个线程，各自持有独立 DsqpExecutor 跑混合读�?}
```

**验收命令**�?
```bash
cargo test --test multi_instance_tests -- --test-threads=8
cargo clippy --test multi_instance_tests -- -D warnings
```

#### S4.28 实现规范

删除以下 4 个文件（mod.rs 未引用，确认不参与编译后直接删）�?
| 文件 | 行数 | 删除理由 |
|------|------|---------|
| `src/executor/vector_ops/search_ops_new.rs` | 241 | mod.rs 未引用；含残�?`static TRANSQL_ENGINE`/`WORKLOAD_TUNER`（已�?search_ops.rs 的实例字段取代）；GBK 乱码注释违反铁律 21 |
| `src/executor/vector_ops/search_ops_final.rs` | 1 | 空文件残�?|
| `src/executor/vector_ops/search_ops_trimmed.rs` | 1 | 空文件残�?|
| `src/executor/vector_ops/search_ops_temp.rs` | 1 | 空文件残�?|

删除后必须验证：

```bash
cargo check --lib        # 编译仍通过
cargo clippy --lib -- -D warnings   # �?dead_code warning
```

#### S4.29 全量审计产出格式

�?plan4.md 4.6.5 节追加一个完整表格（参考格式）�?
| # | 文件 | 变量�?| 类型 | 分类 | 处置决策 |
|---|------|--------|------|------|---------|
| 1 | src/executor/mod.rs:61 | AUTO_ID | AtomicU64 | 白名�?| 保留（原子计数器，多实例共享无竞争） |
| 2 | src/executor/mod.rs:62 | TXN_ID_COUNTER | AtomicU64 | 白名�?| 保留 |
| 3 | src/storage/tokenizer/mod.rs:25 | ADAPTIVE_TOKENIZER | LazyLock | 白名�?| 保留（无状�?tokenizer，初始化后只读） |
| ... | | | | | |
| N | src/storage/observer.rs:20 | EVENT_BUFFER | Lazy<RwLock<...>> | Plan 5/6 范围 | �?Plan 不处理，转交 Plan 5 |

#### S4.30 矛盾修正方案（推荐）

�?4.6.1 表格�?`GLOBAL_DB 移除` 一行改为：

| 验收�?| 检查命�?| 通过标准 |
|---|---|---|
| `GLOBAL_DB` 移除 | `grep -rn "GLOBAL_DB" src/` | �?1 处（仅允�?`src/lib.rs` �?C ABI 兼容 wrapper，必须标�?`// STATIC_OK: C ABI 向后兼容，新代码禁用` 注释�?|

---

## 4.3 验证命令

```bash
# 核心库测�?cargo test --lib

# 多实例测�?cargo test --test multi_instance_tests

# 全量测试
cargo test
```

---

## 4.4 阻塞升级路径

| 阻塞条件 | 影响 |
|----------|------|
| `DsqpExecutor` 未实例化 | Plan 5 无法在其上挂�?`UnifiedLearner` |
| `GLOBAL_DB` 未移�?| Plan 6 插件化时仍依赖全局状�?|

---

## 4.5 输出�?
- `DsqpExecutor` 实例�?- `TableLearningState` 独立
- 多实�?C ABI
- 零全局静态变量（除原子计数器�?
---

## 4.6 验收标准

> **通用铁律**：所有代码必须符�?`.trae/rules/project_rules.md` �?20 条铁律。CI 通过即证明通用铁律达标，不在此重复。以下仅列出 **Plan 4 特有**的全局变量治理验收项�?
### 4.6.1 全局静态变量审计（零容忍）

| 验收�?| 检查命�?| 通过标准 |
|---|---|---|
| 全局 static 数量 | `grep -rn "^pub static \|^static \|^pub(crate) static " src/ \| wc -l` | �?5（仅允许原子计数�?常量�?|
| `once_cell::sync::Lazy` 数量 | `grep -rn "once_cell::sync::Lazy" src/ \| wc -l` | �?3（仅允许无状态工具如 tokenizer�?|
| `static mut` 数量 | `grep -rn "static mut" src/ \| wc -l` | **0**（零容忍，unsafe 全局可变�?|
| `GLOBAL_DB` 移除 | `grep -rn "GLOBAL_DB" src/` | 0 �?|

**白名�?*（允许保留的 static，需在代码注释中标注 `// STATIC_OK: <理由>`）：

| 允许类型 | 示例 | 理由 |
|---------|------|------|
| `staticAtomicU64`（ID/计数器） | `NEXT_TXN_ID: AtomicU64` | 无状态递增，天然线程安�?|
| 编译期常�?| `static MAX_SIZE: usize = 1024` | 不可变，零风�?|
| 无状态全局工具 | tokenizer 正则、SM3 常量�?| 无实例状态，初始化后只读 |

### 4.6.2 DsqpExecutor 实例化（核心�?
| 验收�?| 检查方�?| 通过标准 |
|---|---|---|
| `DsqpExecutor` 含全部状态字�?| �?`src/executor/mod.rs` | `storage_map`、各 index map、learning state 均为实例字段 |
| 无全局 `DsqpExecutor` 单例 | `grep -rn "static.*DsqpExecutor\|Lazy.*DsqpExecutor" src/` | 0 �?|
| 两个独立实例互不干扰 | 运行多实例测�?| 实例 A 写入数据，实�?B 查不到（隔离性） |

### 4.6.3 多实例测试（Plan 4 特有�?
| 验收�?| 检查方�?| 通过标准 |
|---|---|---|
| 多实例隔�?| `cargo test --test multi_instance_tests` | 两个实例独立建表/查询，数据不�?|
| 并发安全 | 运行测试 | �?data race（`cargo test -- --test-threads=8`�?|
| C ABI handle | 运行 `tests/` | `pks_open()` 返回独立 handle，`pks_close()` 释放 |

### 4.6.4 回归验证

| 验收�?| 命令 | 通过标准 |
|---|---|---|
| 核心库测�?| `cargo test --lib` | 全绿（迁移不破坏现有功能�?|
| 配置测试 | `cargo test --test config_*` | 全绿（Plan 1 不退化） |
| 数据正确�?| `cargo test --test data_correctness_tests --test persistence_tests` | 全绿（Plan 3 不退化） |

### 4.6.5 范围核定（重要）

原标�?27 个全局静态变量，实际审计发现 **72 �?*。执行者必须：

1. 列出全部 72 处的文件、变量名、类�?2. 分类：可迁移 / 白名�?/ 待评�?3. 对每一处给出处置决策（迁移到实�?/ 标注白名�?/ 重构消除�?4. 更新 plan4.md 步骤清单覆盖全部 72 �?
**禁止**：只迁移原标称的 27 个，忽略其余 45 处�?