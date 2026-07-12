# OPT-7: Prepared Filter Plan Cache

> 优先级: P2
> 代码量: ~80 行
> 涉及文件: `executor/mod.rs` + `protocol/request.rs`
> 预期收益: 复杂过滤 -30%

---

## 实施步骤

**文件 1**: `src/protocol/request.rs` 添加字段：

```rust
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpRequest {
    // ... 原有字段 ...
    
    /// Prepared Filter ID（可选，启用零解析过滤路径）
    #[serde(default)]
    pub filter_id: Option<String>,
}
```

**文件 2**: `src/executor/mod.rs` 添加缓存：

```rust
use lru::LruCache;
use std::sync::Mutex;

/// Prepared Filter Plan 缓存
///
/// 相同 WHERE 条件只解析一次，后续查询直接使用编译后的过滤计划
lazy_static::lazy_static! {
    static ref FILTER_PLAN_CACHE: Mutex<LruCache<String, FilterPlan>> = 
        Mutex::new(LruCache::new(1000)); // 缓存 1000 个过滤计划
}

/// 编译后的过滤计划（可直接执行）
#[derive(Debug, Clone)]
pub struct FilterPlan {
    /// 字段过滤操作
    pub filters: Vec<(String, FilterOp)>,
    /// 创建时间（用于 LRU 淘汰）
    pub created_at: std::time::Instant,
}

impl DsqpExecutor {
    /// 预编译过滤条件，返回 filter_id
    pub fn prepare_filter(&self, filters: &HashMap<String, Value>) -> PksResult<String> {
        let filter_key = format!("{:?}", filters); // 简单哈希
        
        // 先查缓存
        let mut cache = FILTER_PLAN_CACHE.lock().unwrap();
        if let Some(_cached) = cache.get(&filter_key) {
            return Ok(filter_key);
        }
        
        // 编译过滤计划（复用现有 parse_compound_conditions 逻辑）
        let compiled_filters = super::compound::helpers::parse_compound_conditions_from_value(
            &Value::Object(filters.clone().into_iter().collect())
        );
        
        let plan = FilterPlan {
            filters: compiled_filters,
            created_at: std::time::Instant::now(),
        };
        
        cache.put(filter_key.clone(), plan);
        Ok(filter_key)
    }
    
    /// 使用 filter_id 执行过滤（零解析路径）
    pub fn execute_with_prepared_filter(
        &self, 
        table: &str, 
        filter_id: &str
    ) -> PksResult<Vec<Row>> {
        let cache = FILTER_PLAN_CACHE.lock().unwrap();
        let plan = cache.get(filter_id)
            .ok_or_else(|| PksError::StorageError(format!("Filter plan not found: {}", filter_id)))?;
        
        // 直接使用已编译的过滤计划执行查询
        // ... 复用现有 select 执行逻辑 ...
    }
}
```

---

## 验证方法

```bash
# 编译验证
cargo build --release 2>&1 | grep -E "(error|warning)"

# 性能验证：首次 vs 后续查询延迟对比
cargo test prepared_filter_perf --release -- --nocapture 2>&1 | grep -E "first|subsequent"
```

**预期指标**：
- 首次：正常解析延迟
- 后续：过滤解析开销降为 0，查询延迟降低 10-30%（复杂过滤场景）

---

## 验收标准

| 测试项 | 优化前 | 优化后 | 提升 |
|--------|--------|--------|------|
| 首次查询 (5个过滤条件) | | | 无变化 |
| 后续查询 (相同过滤条件) | | | -30% |
