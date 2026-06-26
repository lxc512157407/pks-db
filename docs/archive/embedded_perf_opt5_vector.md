# OPT-5: 向量零预处理管道

> 优先级: P1
> 代码量: ~30 行
> 涉及文件: `storage/vector/store/features.rs`
> 预期收益: 向量搜索 -5%

---

## 实施步骤

**文件**: `src/storage/vector/store/features.rs`

```rust
// search_with_rbac 或向量搜索入口处
pub fn vector_search(&self, req: &DsqpRequest) -> PksResult<Vec<SearchResult>> {
    let vector = if let Some(normalized) = req.data.get("$vector_normalized") {
        // 客户端已归一化，零预处理直接搜索
        serde_json::from_slice::<Vec<f32>>(normalized.to_string().as_bytes())?
    } else {
        // 原有归一化路径（向后兼容）
        let mut raw = serde_json::from_slice::<Vec<f32>>(
            req.data.get("$vector").unwrap().to_string().as_bytes()
        )?;
        normalize_vector(&mut raw);
        raw
    };
    
    // 直接搜索
    self.hnsw.search(&vector, req.top_k.unwrap_or(10))
}

// 辅助：向量归一化（已有，确保可调用）
fn normalize_vector(v: &mut [f32]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in v {
            *x /= norm;
        }
    }
}
```

---

## 验证方法

```bash
# 编译验证
cargo build --release 2>&1 | grep -E "(error|warning)"

# 性能验证
# 1. 发送 $vector_normalized 字段 vs $vector 字段，对比延迟
cargo test vector_normalized_perf --release -- --nocapture 2>&1 | grep "search time"
```

**预期指标**：
- 向量搜索时间减少：5-10%

---

## 验收标准

| 测试项 | 优化前 | 优化后 | 提升 |
|--------|--------|--------|------|
| 向量搜索 (带 $vector_normalized) | | | -5% |
| 向量搜索 (带 $vector) | | | 无变化 |
