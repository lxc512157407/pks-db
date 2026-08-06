# OPT-6: 查询预算控制

> 优先级: P2
> 代码量: ~50 行
> 涉及文件: `storage/vector/hnsw/search.rs`
> 预期收益: CPU 峰值可控，P99 延迟抖动减少 50%

---

## 实施步骤

**文件**: `src/storage/vector/hnsw/search.rs`

```rust
/// HNSW 搜索预算控制
///
/// 防止 ef 过大时单核满载，导致嵌入式系统响应卡顿
#[derive(Debug, Clone)]
pub struct SearchBudget {
    /// 剩余预算（剩余可访问节点数）
    remaining: std::sync::atomic::AtomicUsize,
}

impl SearchBudget {
    /// 创建新的搜索预算
    pub fn new(budget: usize) -> Self {
        Self {
            remaining: std::sync::atomic::AtomicUsize::new(budget),
        }
    }
    
    /// 扣除预算，返回是否还能继续
    #[inline(always)]
    pub fn consume(&self, cost: usize) -> bool {
        self.remaining.fetch_sub(cost, std::sync::atomic::Ordering::Relaxed) > cost
    }
    
    /// 剩余预算
    #[inline(always)]
    pub fn remaining(&self) -> usize {
        self.remaining.load(std::sync::atomic::Ordering::Relaxed)
    }
}

// 在 search 函数中接入
pub fn search_with_budget(
    &self, 
    query: &[f32], 
    k: usize, 
    budget: Option<SearchBudget>
) -> Vec<(u64, f32)> {
    let budget = budget.unwrap_or_else(|| {
        // 默认预算：ef * 100 或 节点总数的 5%，取较小值
        SearchBudget::new(std::cmp::min(self.ef * 100, self.nodes.len() / 20))
    });
    
    let mut candidates = BinaryHeap::new();
    // ... 原有搜索逻辑 ...
    
    // 在每层遍历中检查预算
    for level in (0..self.layers.len()).rev() {
        if !budget.consume(0) && budget.remaining() == 0 {
            // 预算耗尽，提前终止，返回当前结果
            tracing::debug!("HNSW search budget exhausted, early termination");
            break;
        }
        // ... 层搜索逻辑 ...
        budget.consume(visited_nodes_in_level);
    }
    
    // ... 返回结果
}
```

---

## 验证方法

```bash
# 编译验证
cargo build --release 2>&1 | grep -E "(error|warning)"

# 性能验证：大 ef 搜索是否不会超时
cargo test hnsw_budget_test --release -- --nocapture 2>&1 | grep "budget"

# 验证 CPU 峰值不超过限制
top -d 0.5 -p $(pgrep -f pks-db)
```

**预期指标**：
- 大向量搜索 CPU 峰值可控（< 80% 单核）
- P99 延迟抖动减少 50%

---

## 验收标准

| 测试项 | 优化前 | 优化后 | 提升 |
|--------|--------|--------|------|
| CPU 峰值 (大 ef 搜索) | | | < 80% |
| P99 延迟抖动 | | | -50% |
