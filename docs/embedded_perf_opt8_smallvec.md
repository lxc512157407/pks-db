# OPT-8: 内存布局优化 (SmallVec)

> 优先级: P2
> 代码量: ~50 行
> 涉及文件: `storage/vector/mod.rs` + `Cargo.toml`
> 预期收益: 内存 -20-30%

---

## 实施步骤

**文件 1**: `Cargo.toml` 添加依赖：

```toml
[dependencies]
smallvec = "1.11"
```

**文件 2**: `src/storage/vector/mod.rs` 替换向量类型：

```rust
pub use smallvec::SmallVec;

/// 向量存储类型（SmallVec 优化）
/// dim ≤ 32 时栈上存储，避免堆分配和指针间接访问
/// dim > 32 时自动回退到堆上
pub type Vector = SmallVec<[f32; 32]>;

// 替换所有 Vec<Vec<f32>> 为 Vec<Vector>
// 注意：SmallVec 实现了 Deref<Target=[f32]>，与 Vec<f32> API 兼容
```

---

## 验证方法

```bash
# 编译验证
cargo build --release 2>&1 | grep -E "(error|warning)"

# 内存验证：对比内存占用
# 使用 heaptrack 或 valgrind massif
heaptrack ./target/release/pks-db
```

**预期指标**：
- HNSW 索引内存占用：-20-30%
- 缓存命中率提升（访问更快）

---

## 验收标准

| 测试项 | 优化前 | 优化后 | 提升 |
|--------|--------|--------|------|
| HNSW 索引内存占用 | | | -20% |
| 缓存命中率 | | | 提升 |
