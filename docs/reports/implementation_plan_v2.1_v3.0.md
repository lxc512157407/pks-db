# PKS-DB v2.1 - v3.0 详细实现计划

> **创建日期**: 2026-06-08
> **基于**: 2025-2026 顶会论文调研 + 当前项目状态分析

## 一、v2.1 行级热缓存 + 全扫优化

### 1.1 目标
- 读性能提升 5-10x
- 跳过 mmap + V2 解码开销
- 全表扫描性能优化

### 1.2 技术方案

#### 当前缓存状态

项目已有 moka 缓存 ([cache.rs](file:///F:/datachain/pks-db/src/cache.rs)):
- **QUERY_CACHE**: 查询结果缓存 (8192 条，60s TTL)
- **PLAN_CACHE**: 查询计划缓存 (512 条，300s TTL)

**缺失**: 行级热缓存 (按 (table, key) 缓存 Row 对象)

#### 行级热缓存 (Row-Level Hot Cache)

**核心思想**: 使用 moka 缓存库，按 `(table, key)` 缓存已解码的 Row 对象

```rust
// 伪代码示例 - 添加到 cache.rs
use moka::sync::Cache;

/// 行级热缓存 - 跳过 mmap + V2 解码
static ROW_CACHE: once_cell::sync::Lazy<Cache<(String, i64), Arc<Row>>> =
    once_cell::sync::Lazy::new(|| {
        Cache::builder()
            .max_capacity(100_000)  // 最大缓存行数
            .time_to_idle(Duration::from_secs(300))  // 5分钟未访问淘汰
            .initial_capacity(1024)
            .build()
    });
```

**缓存策略**:
- **写入策略**: Write-Through，同时写入缓存和存储
- **淘汰策略**: W-TinyLFU (moka 内置)
- **缓存键**: `(table_name, row_id)`
- **缓存值**: Arc<Row> 已解码的 Row 结构体

**集成点**:
1. `execute_select()`: 先查缓存，未命中再从存储读取
2. `execute_insert()`: 写入后自动加入缓存
3. `execute_update()`: 更新后刷新缓存
4. `execute_delete()`: 删除后清除缓存

#### 全表扫描优化

**核心思想**: 使用连续内存 buffer 减少堆分配

```rust
// 伪代码示例
fn scan_optimized(table: &str, filters: &Filters) -> Vec<Row> {
    // 预分配连续 buffer
    let mut buffer = Vec::with_capacity(estimated_size);
    
    // 批量读取，减少系统调用
    for chunk in storage.read_chunks(table, CHUNK_SIZE) {
        // 使用 SIMD 加速过滤
        let filtered = simd_filter(chunk, filters);
        buffer.extend(filtered);
    }
    
    buffer
}
```

**优化点**:
1. **预分配 buffer**: 根据表大小预估容量
2. **批量读取**: 每次读取 1000 行，减少系统调用
3. **SIMD 过滤**: 使用 SIMD 加速条件判断
4. **零拷贝**: 尽可能使用引用而非克隆

### 1.3 实现步骤

| 步骤 | 任务 | 预计时间 |
|------|------|----------|
| 1 | 实现 ROW_CACHE 全局缓存 | 2h |
| 2 | 集成到 execute_select/insert/update/delete | 3h |
| 3 | 实现全表扫描优化 | 2h |
| 4 | 基准测试对比 | 1h |
| 5 | 文档更新 | 0.5h |

> 注：moka 依赖已存在 (Cargo.toml L33)，无需添加。

### 1.4 预期收益

| 场景 | 当前延迟 | 优化后延迟 | 提升 |
|------|----------|------------|------|
| 点查询 (1K) | 61 ns | 30 ns | 2x |
| 点查询 (50K) | 400 ns | 80 ns | 5x |
| 全表扫描 (10K) | 3.0 ms | 1.5 ms | 2x |
| 全表扫描 (50K) | 15.1 ms | 7.5 ms | 2x |

---

## 二、v2.2 WAL Group Commit

### 2.1 目标
- 写吞吐提升 8x
- 减少 fsync 系统调用
- 保持数据持久性

### 2.2 技术方案

**核心思想**: 多线程共享 fsync，批量提交 WAL

```rust
// 伪代码示例
struct WalGroupCommiter {
    pending_writes: Mutex<Vec<WalEntry>>,
    commit_interval: Duration,  // 10ms
    max_batch_size: usize,      // 100
}

impl WalGroupCommiter {
    fn commit_loop(&self) {
        loop {
            sleep(self.commit_interval);
            
            let batch = {
                let mut pending = self.pending_writes.lock();
                std::mem::take(&mut *pending)
            };
            
            if !batch.is_empty() {
                // 批量写入 WAL
                self.wal.write_batch(&batch);
                // 单次 fsync
                self.wal.sync();
                // 通知等待线程
                self.notify_waiters();
            }
        }
    }
}
```

**配置参数**:
- `commit_interval`: 10ms (可配置)
- `max_batch_size`: 100 (可配置)
- `sync_mode`: GroupCommit | Immediate | Async

### 2.3 实现步骤

| 步骤 | 任务 | 预计时间 |
|------|------|----------|
| 1 | 设计 WalGroupCommiter 结构 | 1h |
| 2 | 实现批量写入逻辑 | 3h |
| 3 | 实现线程同步机制 | 2h |
| 4 | 集成到写入路径 | 2h |
| 5 | 基准测试对比 | 1h |
| 6 | 文档更新 | 0.5h |

### 2.4 预期收益

| 场景 | 当前吞吐 | 优化后吞吐 | 提升 |
|------|----------|------------|------|
| 单条 Insert | 243K ops/s | 500K ops/s | 2x |
| 批量 Insert (100) | 129K ops/s | 1M ops/s | 8x |

---

## 三、v2.3 Aeris Filter 自适应范围过滤器

### 3.1 目标
- 实现 SIGMOD 2026 论文的自适应范围过滤器
- 优化 DSQP 的 `$gt/$lt/$gte/$lte` 范围查询
- 适合 AI Agent 时序数据

### 3.2 技术方案

**论文**: Aeris Filter: A Strongly and Monotonically Adaptive Range Filter (SIGMOD 2026)

**核心思想**:
- 单调递增调整，不需要重建
- 编码方案实现自适应，无额外空间或操作开销
- 适合时序数据（observe 操作的传感器读数）

```rust
// 伪代码示例
struct AerisFilter {
    // 位图编码
    bitmap: BitVec,
    // 统计信息
    min_value: f64,
    max_value: f64,
    // 自适应参数
    adaptation_rate: f64,
}

impl AerisFilter {
    fn insert(&mut self, value: f64) {
        // 更新统计信息
        self.min_value = self.min_value.min(value);
        self.max_value = self.max_value.max(value);
        
        // 更新位图
        let bucket = self.value_to_bucket(value);
        self.bitmap.set(bucket, true);
    }
    
    fn might_contain(&self, range: Range<f64>) -> bool {
        // 检查位图是否可能包含该范围
        let start_bucket = self.value_to_bucket(range.start);
        let end_bucket = self.value_to_bucket(range.end);
        
        // 检查范围内的位
        for i in start_bucket..=end_bucket {
            if self.bitmap.get(i) {
                return true;
            }
        }
        false
    }
}
```

### 3.3 实现步骤

| 步骤 | 任务 | 预计时间 |
|------|------|----------|
| 1 | 论文深入研读 | 2h |
| 2 | 实现 AerisFilter 结构 | 4h |
| 3 | 实现自适应逻辑 | 3h |
| 4 | 集成到范围查询路径 | 2h |
| 5 | 基准测试对比 | 1h |
| 6 | 文档更新 | 0.5h |

### 3.4 预期收益

| 场景 | 当前延迟 | 优化后延迟 | 提升 |
|------|----------|------------|------|
| 范围查询 (10K) | 1.19 ms | 0.5 ms | 2.4x |
| 范围查询 (50K) | 6.92 ms | 2.5 ms | 2.8x |

---

## 四、v2.4 LAI 自适应索引增强

### 4.1 目标
- 查询越多索引越完善
- 1.2-5.6x 查询性能提升
- 自动推荐最优索引策略

### 4.2 技术方案

**论文**: Learned Adaptive Indexing (arXiv:2508.03471) + LITune (SIGMOD 2025)

**核心思想**:
- 查询执行过程中顺便构建索引
- 结合 ML 预测未来查询负载
- 天然匹配 AI Agent 不均匀查询模式

```rust
// 伪代码示例
struct LearnedAdaptiveIndex {
    // 查询特征统计
    query_stats: HashMap<String, QueryFeature>,
    // 索引推荐器
    index_recommender: IndexRecommender,
    // 自动调优器
    auto_tuner: AutoTuner,
}

impl LearnedAdaptiveIndex {
    fn record_query(&mut self, query: &DsqpRequest) {
        // 记录查询特征
        let feature = extract_feature(query);
        self.query_stats.entry(feature.field.clone())
            .and_modify(|s| s.query_count += 1)
            .or_insert(feature);
    }
    
    fn recommend_indexes(&self) -> Vec<IndexRecommendation> {
        // 基于查询统计推荐索引
        self.index_recommender.recommend(&self.query_stats)
    }
    
    fn auto_tune(&mut self) {
        // 自动调整索引参数
        self.auto_tuner.tune(&self.query_stats);
    }
}
```

### 4.3 实现步骤

| 步骤 | 任务 | 预计时间 |
|------|------|----------|
| 1 | 扩展 QueryFeature 统计 | 2h |
| 2 | 实现 IndexRecommender | 4h |
| 3 | 实现 AutoTuner | 3h |
| 4 | 集成到查询路径 | 2h |
| 5 | 基准测试对比 | 1h |
| 6 | 文档更新 | 0.5h |

### 4.4 预期收益

| 场景 | 当前延迟 | 优化后延迟 | 提升 |
|------|----------|------------|------|
| 点查询 (自适应后) | 400 ns | 100 ns | 4x |
| 范围查询 (自适应后) | 6.92 ms | 1.5 ms | 4.6x |

---

## 五、v2.5 FFX 向量化执行引擎（远期）

### 5.1 目标
- 优化 Join 密集查询
- 集成 LLM 语义算子
- 减少中间结果爆炸

### 5.2 技术方案

**论文**: FFX: Factorized and Vectorized Execution (SIGMOD 2026)

**核心思想**:
- Packed factorized vectors，支持任意因式化方案
- 向量化执行 + 优雅降级
- 级联更新算子
- 因式化语义处理（LLM 优化）

### 5.3 实现阶段

| 阶段 | 任务 | 预计时间 |
|------|------|----------|
| 1 | 论文深入研读 + 原型设计 | 1 周 |
| 2 | 实现 Packed Factorized Vectors | 2 周 |
| 3 | 实现向量化算子 | 2 周 |
| 4 | 集成 LLM 语义算子 | 1 周 |
| 5 | 基准测试 + 优化 | 1 周 |

---

## 六、v3.0 GPU 加速（远期）

### 6.1 目标
- 十亿级向量搜索
- GPU 异步 I/O 流水线
- 消除存储-计算瓶颈

### 6.2 技术方案

**论文**: FlashANNS (SIGMOD 2026)

**核心思想**:
- GPU 驱动的异步 I/O 流水线
- 计算-内存分离架构
- 十亿级向量数据集支持

### 6.3 实现阶段

| 阶段 | 任务 | 预计时间 |
|------|------|----------|
| 1 | GPU 环境搭建 + CUDA 集成 | 1 周 |
| 2 | 实现 GPU 向量计算 | 2 周 |
| 3 | 实现异步 I/O 流水线 | 2 周 |
| 4 | 集成到 HNSW 索引 | 1 周 |
| 5 | 基准测试 + 优化 | 1 周 |

---

## 七、生态集成计划

### 7.1 pks-sdk-python (v2.2)

**目标**: Python 绑定 + DSQP 客户端

**技术方案**:
- 使用 PyO3 实现 Rust → Python 绑定
- 提供 Pythonic API
- 支持 async/await

```python
# 伪代码示例
import pks_db

async def main():
    db = pks_db.connect("pks://localhost:8080")
    
    # 插入
    await db.insert("users", {"name": "Alice", "age": 30})
    
    # 查询
    users = await db.select("users", filters={"age": {"$gt": 25}})
    
    # 向量搜索
    results = await db.vector_search("articles", vector=[0.1, ...], top_k=10)
```

### 7.2 LangChain VectorStore (v2.3)

**目标**: 3 行代码接入 pks-db 向量检索

```python
# 伪代码示例
from langchain.vectorstores import PKSDB

vectorstore = PKSDB(
    connection_string="pks://localhost:8080",
    collection_name="documents",
    embedding_function=embeddings,
)
```

### 7.3 LlamaIndex 集成 (v2.3)

**目标**: 与 LangChain 并行

```python
# 伪代码示例
from llama_index.vector_stores import PKSDBVectorStore

vector_store = PKSDBVectorStore(
    connection_string="pks://localhost:8080",
    collection_name="documents",
)
```

---

## 八、时间线总览

```
2026-06 (当前)
├── v2.1 行级热缓存 + 全扫优化 (1 周)
└── v2.2 WAL Group Commit + Python SDK (2 周)

2026-07
├── v2.3 Aeris Filter + LangChain/LlamaIndex (2 周)
└── v2.4 LAI 自适应索引增强 (1 周)

2026-08+
├── v2.5 FFX 向量化执行引擎 (7 周)
└── v3.0 GPU 加速 (7 周)
```

---

## 九、风险评估

| 风险 | 影响 | 缓解措施 |
|------|------|----------|
| moka 缓存一致性 | 数据不一致 | Write-Through + 失效通知 |
| WAL Group Commit 数据丢失 | 可靠性 | 可配置 sync_mode，支持 Immediate 模式 |
| Aeris Filter 实现复杂度 | 进度延迟 | 分阶段实现，先实现基础版本 |
| FFX 论文理解难度 | 设计偏差 | 深入研读 + 原型验证 |
| GPU 环境兼容性 | 可移植性 | CPU fallback + 条件编译 |

---

## 十、参考资料

1. **Aeris Filter**: SIGMOD 2026, Yuvaraj Chesetti et al.
2. **FFX**: SIGMOD 2026, Sunny Yasser et al.
3. **FlashANNS**: SIGMOD 2026, Yang Xiao et al.
4. **LAI**: arXiv:2508.03471, Das & Ray
5. **LITune**: SIGMOD 2025, Wang et al.
6. **moka**: https://github.com/moka-rs/moka
7. **PyO3**: https://pyo3.rs/
