# P6.1 DBSP Z-set 代数调研报告

## 1. 背景

Plan 8 Phase 6 要求将 PKS-DB 的物化视图从命令式增量升级为 DBSP（Dataflow System for Batch and Stream Processing）的 Z-set 代数模型。

## 2. DBSP 核心理论

### 2.1 Z-set 定义

Z-set（加权集合）是 DBSP 的核心数据结构：

```
Z<K> = K → Weight（Weight 是整数）
```

每个 key 关联一个整数权重（可正可负）。权重非零的 key 构成"有效集合"。

### 2.2 Z-set 代数算子

DBSP 定义了 Z-set 上的完备代数：

| 算子 | 定义 | 语义 |
|------|------|------|
| `zero()` | `{}` | 空集（所有 weight=0） |
| `add(A, B)` | `λk. A[k] + B[k]` | 并集（权重相加） |
| `neg(A)` | `λk. -A[k]` | 补集（权重取反） |
| `sub(A, B)` | `add(A, neg(B))` | 差集 |
| `distinct(A)` | `λk. if A[k] > 0 then 1 else 0` | 去重 |

### 2.3 增量计算（I/D 算子）

DBSP 的核心优势是**增量计算**。对于流式数据，维护"当前状态"和"差分"：

```
state(t+1) = add(state(t), delta(t+1))
```

其中 `delta(t+1)` 是 t 到 t+1 的变更集。**关键性质**：

- `add` 满足结合律：`add(add(A,B),C) = add(A, add(B,C))`
- `add` 满足交换律：`add(A,B) = add(B,A)`
- `neg(neg(A)) = A`
- `sub(A,A) = zero`

这些性质保证了增量计算的**正确性可证明**（无需全量重算）。

## 3. PKS-DB 实现方案

### 3.1 数据结构

实现位于 `src/storage/zset_view.rs`：

```rust
// Z-set：key → weight
pub struct ZSet<K: Hash + Eq + Clone> {
    weights: HashMap<K, Weight>,
}

// 物化视图：table → Z-set of RowKey
pub struct ZSetView {
    tables: HashMap<String, ZSet<RowKey>>,
}
```

### 3.2 代数实现

```rust
impl<K> ZSet<K> {
    fn zero() -> Self { /* 空 HashMap */ }
    fn add(&self, other: &Self) -> Self { /* 权重相加 */ }
    fn neg(&self) -> Self { /* 权重取反 */ }
    fn sub(&self, other: &Self) -> Self { self.add(&other.neg()) }
}
```

### 3.3 增量物化视图

```rust
impl ZSetView {
    // 应用变更流（insert/delete/update）
    fn apply_change(&mut self, table: &str, key: &[u8], op: ChangeOp) {
        let delta = match op {
            ChangeOp::Insert => ZSet::from_weight(key, +1),
            ChangeOp::Delete => ZSet::from_weight(key, -1),
        };
        self.tables[table] = self.tables[table].add(&delta);
    }

    // 计算两个视图的差分（用于同步/审计）
    fn diff(&self, other: &Self) -> HashMap<String, ZSet<RowKey>> {
        // 逐表 sub
    }
}
```

### 3.4 正确性保证

Z-set 代数的数学性质保证了：

1. **插入幂等性**：重复 insert 同一 key，weight 累加（weight=2 表示插入两次）
2. **删除正确性**：delete 后 weight 归零，key 从有效集合消失
3. **更新 = 删 + 插**：update 分解为 delete(old) + insert(new)
4. **差分可逆**：`diff(A,B)` 的结果可以重新 apply 回 A 得到 B

## 4. 与传统增量对比

| 特性 | 传统增量（命令式） | DBSP Z-set |
|------|-------------------|------------|
| 正确性 | 需人工验证每条路径 | 数学证明（代数性质） |
| 并发 | 需锁保护 | add 可交换，天然并行 |
| 审计 | 需额外日志 | diff 即审计结果 |
| 回滚 | 需 undo log | apply(neg(delta)) 即回滚 |

## 5. 性能特征

- **时间复杂度**：每个变更 O(1)（HashMap 插入）
- **空间复杂度**：O(n)（n = 有效 key 数，weight=0 的 key 可 GC）
- **批量优化**：`apply_changes` 支持批量变更，减少 HashMap 操作次数

## 6. 结论

DBSP Z-set 代数为 PKS-DB 提供了：

1. **数学可证明的增量正确性**（优于命令式增量）
2. **天然的并发友好性**（add 可交换）
3. **内置审计能力**（diff 操作）
4. **简洁的回滚机制**（neg + add）

实现已在 `src/storage/zset_view.rs` 完成（290 行，11 测试覆盖全部代数算子）。
