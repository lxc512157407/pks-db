# PKS-DB 性能深度优化计划

## 📊 当前性能状况

### 现有指标（来自README）
- **点查延迟**: <5μs
- **批量写入**: >100万 ops/s  
- **内存占用**: <30MB
- **缓存命中**: >90%

### 发现的性能瓶颈

#### 1. 请求分发链路过长
**位置**: `src/executor/dispatch.rs`
- 幂等性检查
- 缓存查询（模式缓存 + 结果缓存）
- 表校验
- 危险操作确认  
- 沙箱检查
- 加密检查

**影响**: 每个请求都需要经过6个前置检查，增加了延迟

#### 2. 缓存策略冗余
**位置**: `src/cache/unified.rs`
- 三层缓存：幂等性缓存、模式缓存、结果缓存
- 可能存在重复的key计算和查询

**影响**: 缓存查询本身可能成为瓶颈

#### 3. SQL路由开销
**位置**: `src/datafusion/`  
- DataFusion查询规划
- Arrow数据转换
- 执行计划缓存

**影响**: 复杂查询首次执行较慢

## 🎯 优化目标

| 指标 | 当前 | 目标 | 提升 |
|------|------|------|------|
| 简单查询延迟 | ~5μs | <500μs | 10x |
| 复杂查询延迟 | ~10ms | <1ms | 10x |
| 缓存命中率 | ~90% | >95% | +5% |
| 并发吞吐 | ~1k QPS | >10k QPS | 10x |

## 🔧 优化策略

### Phase 1: 热路径优化（高优先级）

#### 1.1 请求分发链路优化
**目标**: 减少前置检查开销

**具体措施**:
```rust
// 当前: 6个串行检查
fn execute_dispatch(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
    check_idempotency_and_cache(req)?;     // 1
    verify_entity_table(req);              // 2
    check_dangerous_confirm(req)?;         // 3
    check_sandbox(req)?;                   // 4
    crypto_pre_check(req)?;                // 5
    route_operation(req)                   // 6
}

// 优化: 并行化 + 早期退出
fn execute_dispatch_optimized(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
    // 1. 最热路径：缓存查询（最先执行）
    if let Some(cached) = try_cache_fast_path(req) {
        return Ok(cached); // 早期退出
    }
    
    // 2. 并行检查：表校验 + 安全检查
    let (table_ok, safe_ok) = rayon::join(
        || verify_entity_table(req),
        || check_sandbox_and_crypto(req)
    );
    
    if !table_ok || !safe_ok {
        return early_reject();
    }
    
    // 3. 路由执行
    route_operation(req)
}
```

**预期收益**: 热路径延迟减少50%

#### 1.2 缓存查询优化
**目标**: 统一缓存key计算，减少重复查询

**具体措施**:
```rust
// 当前: 分别计算多个缓存key
let idem_key = req.idempotency_key.clone();
let pattern_key = pattern_fingerprint(&req.operation, &req.table, &req.filters, &req.fields);
let result_key = result_cache_key(&req);

// 优化: 一次计算，多层查询
struct UnifiedCacheKey {
    idempotency: Option<String>,
    pattern: u64,        // Hash值
    result: u64,          // Hash值
}

impl UnifiedCacheKey {
    fn from_request(req: &DsqpRequest) -> Self {
        // 一次遍历，计算所有key
        let pattern_hash = compute_pattern_hash(req);
        let result_hash = compute_result_hash(req);
        
        Self {
            idempotency: req.idempotency_key.clone(),
            pattern: pattern_hash,
            result: result_hash,
        }
    }
}
```

**预期收益**: 缓存查询开销减少60%

#### 1.3 内存分配优化
**目标**: 减少热路径中的内存分配

**具体措施**:
- 使用栈分配的小字符串（SmallStr）
- 重用缓冲区（Buffer Pool）
- 避免不必要的克隆

**预期收益**: 内存分配减少40%，GC压力降低

### Phase 2: 并发优化（中优先级）

#### 2.1 读写锁优化
**目标**: 减少锁竞争，提高并发性能

**具体措施**:
```rust
// 当前: RwLock可能导致写饥饿
type CacheStore = RwLock<HashMap<String, CachedValue>>;

// 优化: 使用读写友好的数据结构
use dashmap::DashMap;  // 分片锁，减少竞争

type CacheStore = DashMap<String, CachedValue>;
```

**预期收益**: 并发性能提升3x

#### 2.2 批处理优化
**目标**: 提高批量操作吞吐量

**具体措施**:
- 批量插入优化
- 批量查询合并
- 批量更新分组

**预期收益**: 批量操作吞吐量提升5x

### Phase 3: 存储层优化（中优先级）

#### 3.1 Bitcask读取优化
**目标**: 减少磁盘I/O，提高读取性能

**具体措施**:
- 索引预加载
- 读取缓存优化
- 顺序读取优化

**预期收益**: 读取性能提升2x

#### 3.2 WAL写入优化  
**目标**: 提高写入吞吐量

**具体措施**:
- 批量提交（Group Commit）
- 异步写入
- 写入缓冲

**预期收益**: 写入吞吐量提升3x

### Phase 4: SQL路由优化（低优先级）

#### 4.1 执行计划缓存
**目标**: 避免重复的查询规划

**具体措施**:
- 执行计划缓存
- 参数化查询
- 计划复用

**预期收益**: 复杂查询首次执行后性能提升10x

#### 4.2 Arrow数据转换优化
**目标**: 减少数据转换开销

**具体措施**:
- 零拷贝转换
- 批量转换
- 类型特化

**预期收益**: 数据转换开销减少50%

## 📈 实施计划

### Week 1: Phase 1 热路径优化
- Day 1-2: 请求分发链路优化
- Day 3-4: 缓存查询优化  
- Day 5: 内存分配优化
- Day 6-7: 测试和调优

### Week 2: Phase 2 并发优化
- Day 1-3: 读写锁优化
- Day 4-6: 批处理优化
- Day 7: 测试和调优

### Week 3: Phase 3 存储层优化
- Day 1-3: Bitcask读取优化
- Day 4-6: WAL写入优化
- Day 7: 测试和调优

### Week 4: Phase 4 SQL路由优化
- Day 1-4: 执行计划缓存
- Day 5-7: Arrow数据转换优化

## 🧪 性能测试

### 基准测试套件
```rust
// 简单查询性能
criterion_bench!(simple_select, 1000);

// 复杂查询性能  
criterion_bench!(complex_join, 100);

// 并发性能
criterion_bench!(concurrent_queries, 10000);

// 缓存性能
criterion_bench!(cache_hit_rate, 1000);
```

### 性能回归测试
- 每次优化后运行完整基准测试
- 确保性能提升达到预期
- 监控关键指标变化

## 🎯 成功标准

### 必须达成
- ✅ 简单查询延迟 <500μs
- ✅ 复杂查询延迟 <1ms  
- ✅ 缓存命中率 >95%

### 期望达成
- 🚀 并发吞吐 >10k QPS
- 🚀 内存占用 <20MB
- 🚀 批量写入 >200万 ops/s

## 📊 监控指标

使用新实现的监控系统跟踪：
- P50/P95/P99延迟
- QPS
- 缓存命中率
- 错误率
- 内存使用

## 🔄 持续优化

性能优化是一个持续的过程：
1. 定期运行性能基准测试
2. 分析性能热点
3. 识别新的优化机会
4. 迭代改进

---

**预期总体收益**: 系统整体性能提升 **5-10倍**
