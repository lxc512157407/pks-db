# 性能调优

本指南介绍 PKS-DB 的性能调优方法，涵盖 Bitcask 引擎调优、缓存配置、HNSW 参数调优、批量插入优化、PAX 列存引擎、GPU 加速以及基准测试工具。

!!! info "性能基线"
    PKS-DB v0.9 的典型性能：点查询 < 5µs，PAX 列存批量写入 1.33亿 rows/s（7.5ms/百万行），HNSW 搜索 243µs@10K，BM25 搜索 303µs@10K。

!!! warning "数字可信度"
    以上基线为**单次运行快照**，受硬件/编译选项/数据分布影响显著，**非对外承诺性能**。
    建议在目标环境用 `cargo bench` 自行复现。

---

## 1. Bitcask 引擎调优

Bitcask 是 PKS-DB 的默认存储引擎，基于追加写入日志 + 哈希索引。

### 1.1 Region 大小

Region 是 Bitcask 的数据分区单元。Region 满后自动 rollover 到新 Region，封存的 Region 会触发优化（Zone Map、Field Index 构建）。

```
Region 生命周期:
  Active（可读写）→ 封存（只读）→ 优化（构建索引）→ 稳定
```

| Region 大小 | 写入吞吐 | 读取延迟 | 内存占用 |
|:---|:---|:---|:---|
| 小（64MB） | 高 | 低（索引小） | 低 |
| 大（256MB） | 更高 | 略高 | 中 |
| 超大（1GB） | 最高 | 高（索引大） | 高 |

!!! tip "Region 大小选择"
    - **AI Agent 场景**（频繁点查）：小 Region（64-128MB），索引常驻内存。
    - **日志/时序场景**（批量写入）：大 Region（256MB+），减少 rollover 开销。

### 1.2 Buffer 阈值

写入 Buffer 达到阈值时触发刷盘（Group Commit）：

```
写入 Buffer ──累积──→ 达到阈值 ──触发──→ Group Commit（批量刷盘）
```

| 策略 | Buffer 阈值 | 效果 |
|:---|:---|:---|
| 低延迟 | 小（1-4KB） | 刷盘频繁，延迟低但吞吐低 |
| 高吞吐 | 大（64-256KB） | 刷盘少，吞吐高但延迟略高 |
| 平衡 | 中（16-32KB） | 兼顾延迟和吞吐 |

!!! info "Group Commit 优势"
    PKS-DB 实现了真正的 Group Commit（区别于逐条刷盘）。多个写入请求在 Buffer 中合并，一次性刷盘，吞吐可达 > 1M ops/s。

### 1.3 VLog 分离

大值（> 阈值）自动分离到 VLog（Value Log），避免 Region 膨胀：

```
小值（< 阈值）→ 直接存储在 Region 中
大值（≥ 阈值）→ 存储在 VLog 中，Region 只保存指针
```

!!! tip "向量数据与 VLog"
    向量字段（如 768 维 float = 3KB）通常会触发 VLog 分离。这避免了 Region 被大向量填满，保持小值查询的高效。

---

## 2. 缓存配置

PKS-DB 使用 moka 缓存（TinyLFU 驱逐策略）进行多层缓存。

### 2.1 缓存层次

```
请求 → 结果缓存（命中？）→ 行缓存（命中？）→ 存储引擎（磁盘/内存）
         ↑ moka TinyLFU      ↑ 行级缓存        ↑ Bitcask / PAX
```

| 缓存层 | 缓存内容 | 命中延迟 | 失效时机 |
|:---|:---|:---|:---|
| 结果缓存 | 完整查询结果 | ~1µs | 数据变更（insert/update/delete） |
| 行缓存 | 单行数据 | ~2µs | 行被修改 |
| 计划缓存 | 查询执行计划 | ~5µs | Schema 变更 |

### 2.2 缓存命中率优化

```python
# 查看缓存统计
stats = db.execute({"operation": "query", "table": "_meta_cache_stats"})
print(f"命中率: {stats.get('hit_rate', 0):.1%}")
```

!!! tip "提高缓存命中率"
    - **热点数据**：频繁查询的数据会自动被 TinyLFU 保留在缓存中。
    - **批量写入后清缓存**：大批量 insert 后缓存会大量失效，可手动清缓存预热。
    ```python
    # 大批量导入后清空缓存
    db.execute({"operation": "insert", "table": "t", "data": bulk_data})
    # 缓存自动失效，下次查询重建
    ```

---

## 3. HNSW 参数调优

HNSW（Hierarchical Navigable Small World）是 PKS-DB 的向量索引算法。三个核心参数影响召回率和延迟。

### 3.1 参数说明

| 参数 | 作用 | 默认值 | 影响 |
|:---|:---|:---|:---|
| `M` | 每个节点的最大邻居数 | 16 | M 越大 → 召回越高、内存越大、构建越慢 |
| `ef_construction` | 构建时的搜索宽度 | 200 | 越大 → 索引质量越高、构建越慢 |
| `ef_search` | 查询时的搜索宽度 | 64 | 越大 → 召回越高、查询越慢 |

### 3.2 参数选择指南

```
数据量 vs 推荐参数:

  < 1K 向量   → M=8,  ef_construction=100, ef_search=32   （小数据，暴力更快）
  1K-10K      → M=12, ef_construction=150, ef_search=48
  10K-100K    → M=16, ef_construction=200, ef_search=64   （默认，平衡）
  100K-1M     → M=24, ef_construction=300, ef_search=96
  > 1M        → M=32, ef_construction=400, ef_search=128  （大数据，需高召回）
```

!!! tip "召回率 vs 延迟的权衡"
    | 调整方向 | 召回率 | 延迟 |
    |:---|:---|:---|
    | 增大 `ef_search` | ↑ | ↑ |
    | 增大 `M` | ↑ | ↑（内存也↑） |
    | 减小 `ef_search` | ↓ | ↓ |

### 3.3 自适应搜索

PKS-DB 集成了 DABS（Distance Adaptive Beam Search）和 SHG（层级快捷导航）等优化，可根据查询距离自适应调整搜索宽度：

```
查询距离近（高相似度）→ 缩小搜索宽度 → 更快
查询距离远（低相似度）→ 扩大搜索宽度 → 更高召回
```

!!! info "无需手动调参的自适应"
    v0.8+ 的自适应搜索（`search_adaptive`）会根据查询自动选择最优 ef_search，大多数场景无需手动调参。

---

## 4. 批量插入优化

### 4.1 批量 vs 单条

```python
# ❌ 慢：循环单条插入（FFI 开销 × N）
for item in items:
    db.execute({"operation": "insert", "table": "t", "data": item})

# ✅ 快：批量插入（一次 FFI 调用）
db.execute({"operation": "insert", "table": "t", "data": items})
```

| 方式 | 10K 条记录耗时 | 吞吐 |
|:---|:---|:---|
| 单条循环 | ~2s | ~5K ops/s |
| 批量插入 | ~10ms | ~1M ops/s |

!!! warning "批量大小上限"
    单次批量插入建议不超过 10,000 行。超过会触发 `BATCH_LIMIT_EXCEEDED` 错误。

### 4.2 Rust 侧批量插入

```rust
// Rust 可使用 execute_batch 进一步优化
let requests: Vec<DsqpRequest> = items.iter().map(|item| {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: serde_json::json!(item),
        ..Default::default()
    }
}).collect();

let results = db.execute_batch(&requests);
```

### 4.3 预分配 ID

```python
# ✅ 预先生成所有 ID，避免插入时生成
ids = range(start_id, start_id + len(items))
for item, id_ in zip(items, ids):
    item["id"] = id_

db.execute({"operation": "insert", "table": "t", "data": items})
```

---

## 5. PAX 列存引擎

PAX（Partition Attributes Across）是 PKS-DB 的列式存储引擎，适合分析型查询。

### 5.1 行存 vs 列存

| 维度 | Bitcask（行存） | PAX（列存） |
|:---|:---|:---|
| 最佳场景 | 点查、OLTP | 聚合扫描、OLAP |
| 读取方式 | 整行读取 | 只读请求列 |
| 压缩率 | 低 | 高（LZ4 列压缩） |
| 批量写入 | 追加（快） | **7.5ms/百万行（1.33亿 rows/s）** |
| 点查延迟 | < 5µs | < 200ns（key_index O(1)） |
| 列扫描（百万行） | — | < 50ms |
| 内存/行 | ~0.15 KB | ~0.15 KB |

### 5.2 PAX 写入性能

PAX 列存引擎支持两种写入 API：

| API | 路径 | 峰值性能 | 适用场景 |
|:---|:---|:---|:---|
| `insert_many_binary` | CompactValue 行写 | 8200万 rows/s | 通用行式数据 |
| `insert_many_typed` | TypedColumnSlice 列写 | **1.33亿 rows/s** | 列式数据，schema 已知 |

**写入优化技术**（959ms → 7.5ms，128x 加速）：

| 技术 | 效果 |
|:---|:---|
| mimalloc 全局分配器 | ~10% 全局加速 |
| FxHash 替代 SipHash | 3x hash 加速 |
| ShardedKeyIndex 16分片并行 | key_index insert 并行化 |
| SeqFastPath Vec 直索引 | 连续 key 无 hash O(1) |
| TypedColumnSlice 列式 API | 零 enum per-row |
| fuse zone_map + min/max 到 build | 消除二次扫描 |
| get_unchecked | 消除 bounds check |
| ColAcc 单类型 buffer | 消除 5x 预分配 |
| estimated_size fuse | register 零重算 |
| par_chunks 62 block × 32 线程 | 全程并行构建 |

### 5.3 使用 PAX 引擎

```rust
// Rust: 创建 PAX 内存数据库
let db = PksDb::open_pax_memory()?;
```

```python
# Python: 通过 DSQP 使用列存操作
db.execute({
    "operation": "columnar_create",
    "table": "analytics"
})

db.execute({
    "operation": "columnar_insert",
    "table": "analytics",
    "data": [...]
})

# 列存聚合扫描
db.execute({
    "operation": "columnar_aggregate",
    "table": "analytics",
    "column": "revenue",
    "agg_type": "sum"
})
```

!!! tip "何时用 PAX"
    - 报表统计（SUM/AVG/COUNT over 百万行）
    - 只需要部分列的大表扫描（`SELECT col1, col2 FROM huge_table`）
    - 时序数据分析

---

## 6. GPU 加速

PKS-DB 通过 Vulkan（ash 绑定）实现 GPU 加速，主要加速向量距离计算和批量操作。

### 6.1 启用 GPU

```toml
# Cargo.toml（默认已启用）
[dependencies]
pks-db = { version = "0.8", features = ["gpu"] }
```

```bash
# 默认构建即含 GPU 支持
cargo build --release
```

### 6.2 GPU 加速场景

| 操作 | CPU | GPU | 加速比 |
|:---|:---|:---|:---|
| 向量 L2 距离（100K × 768dim） | ~12ms | ~1-2ms | 5-10x |
| 向量余弦距离（100K × 768dim） | ~16ms | ~2-3ms | 5-8x |
| 批量向量搜索 | 基准 | 更快 | 取决于数据量 |

!!! info "GPU 自动触发"
    GPU 加速在数据量超过阈值（默认 1000 条向量）时自动触发，无需手动切换。小数据量仍用 CPU（避免 GPU 启动开销）。

!!! warning "GPU 要求"
    `gpu` feature 需要 Vulkan 驱动支持。无 GPU 环境下用 `--no-default-features` 构建，PKS-DB 会自动回退到 CPU SIMD。

---

## 7. 基准测试工具

PKS-DB 内置多种基准测试工具：

### 7.1 内置 Benchmark

```bash
# 运行 DSQP 基准测试
cargo bench --bench dsqp_benchmark

# 引擎级基准测试
cargo bench --bench engine_benchmark

# 100 万行写入测试
cargo bench --bench benchmark_1m

# PAX 列存基准
cargo bench --bench pax_benchmark

# 综合基准（所有模块）
cargo bench --bench comprehensive_benchmark
```

### 7.2 自定义基准测试

```rust
use criterion::{black_box, criterion_group, criterion_main, Criterion};
use pks_db::{PksDb, DsqpRequest, DsqpOperation};

fn bench_point_lookup(c: &mut Criterion) {
    let db = PksDb::open_memory().unwrap();
    // ... 初始化数据 ...

    c.bench_function("point_lookup", |b| {
        b.iter(|| {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("id".into(), json!(1))]),
                ..Default::default()
            };
            black_box(db.execute(&req).unwrap());
        })
    });
}

criterion_main!(criterion_group!(benches, bench_point_lookup));
```

### 7.3 性能指标参考

基于 PKS-DB v0.9（32 核 CPU，Release 构建，mimalloc）：

| 操作 | 数据量 | 延迟 | 吞吐 |
|:---|:---|:---|:---|
| 点查询 | 1M 行 | < 5µs | ~200K QPS |
| PAX 点查（key_index） | 1M 行 | ~190ns | — |
| **PAX 批量写入（Typed）** | **1M 行** | **7.5ms** | **1.33亿 rows/s** |
| **PAX 批量写入（Binary）** | **1M 行** | **12ms** | **8200万 rows/s** |
| HNSW 搜索 | 10K 向量 | ~243µs | ~4,100 QPS |
| BM25 搜索 | 10K 文档 | ~303µs | ~3,300 QPS |
| 混合搜索 | 10K 文档 | ~500µs | ~2,000 QPS |
| PAX 列扫描 | 1M 行 | ~50ms | — |
| LZ4 压缩 | 1M i64 | ~3ms | 333M/s |

---

## 8. 调优检查清单

!!! tip "性能调优检查清单"
    - [ ] 使用 `--release` 编译（LTO + opt-level=3）
    - [ ] 批量插入而非循环单条
    - [ ] 高频过滤字段标记 `indexed`
    - [ ] 有序字段标记 `zone_map`
    - [ ] HNSW 参数匹配数据量级
    - [ ] 分析型查询使用 PAX 引擎
    - [ ] GPU 环境启用 `gpu` feature
    - [ ] 监控缓存命中率
    - [ ] 大值数据触发 VLog 分离

---

## 下一步

- [Rust API 使用](rust-api.md) — Feature Flags 和构建配置
- [Schema 定义](schema.md) — 索引和 Zone Map 的 Schema 配置
- [安全与加密](security.md) — 加密对性能的影响
