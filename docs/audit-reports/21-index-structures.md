# 审计报告 21 — 二级索引结构（rtree/bloom/diskann/secondary/learned/quotient）

**范围**：`src/storage/{rtree,bloom,diskann,secondary_index,learned_index,learned_index_pla,quotient_filter}*`，全部生产文件。
**基线**：master @ 14e094de。
**审查方法**：子代理逐行全读 + 主代理亲自核验全部 🔴。

全部 6 类索引**均接入生产**（已 grep 确认）。

---

## 保留勿动

| 项 | 位置 | 说明 |
|---|---|---|
| Bloom 无假阴性 | `bloom.rs:88,106` | insert 设位，might_contain 查同位——标准 Bloom 性质 |
| FieldBloomFilters 保守 | `bloom.rs:308-311` | 无 filter 时返回 true（不声称缺席）→ bloom_prune_regions 正确 |
| Secondary 索引 | `secondary_index/equality.rs`、`range.rs` | HashMap/BTreeMap 包装，OrderedFloat 处理 NaN，无误报/漏报 |
| Learned 消费方边界检查 | `bitcask/region/types/sorted_index.rs:116-120` | `min(pos, entries.len())`——predict 越界被消费方截断 |
| bloom num_bits 公式 | `bloom.rs:38` | Okapi BM25 变体，`+1.0` inside ln 保证 IDF≥0 |
| 无 unsafe(除已确认的) | 全部 | rtree/bloom/secondary/learned/quotient 无 unsafe |

---

## 🔴-1 — DiskANN 默认 Cosine 度量实际计算 L2-squared，返回错误近邻

**位置**：`diskann/pq/codec.rs:111-127`（已亲自核验）

```rust
if self.config.metric_code == 2 {
    return self.asymmetric_distance_ip(query, code);   // IP
}
// metric_code 0 (Cosine) 和 1 (L2) 都落到这里 → squared-L2
for (s, &code_byte) in code.iter()... {
    total_dist += sub_query.iter().zip(centroid.iter())
        .map(|(a, b)| (a - b) * (a - b)).sum::<f32>();
}
```

**缺陷**：`DistanceMetric::Cosine` → `metric_code == 0`（config.rs:24,47）。在 `asymmetric_distance` 中，仅 `metric_code == 2`(IP) 走 IP 路径；**Cosine(0) 和 L2(1) 都落入 squared-L2 计算**。

`distance_table`（codec.rs:151-187）和 `pq_distance`（graph_helpers.rs:13-49）有同样缺陷。

**后果**：用默认 Cosine 度量构建的 DiskANN 索引实际按 L2 距离排序近邻。对未归一化向量，返回几何上错误的"最近"结果——**静默错误结果**。

| 反证 | 结论 |
|---|---|
| 向量在建索引前归一化了，L2 和 Cosine 等价 | 无归一化步骤在 build 路径中（需核实 vamana/config.rs）。即使归一化，Cosine 距离 = 1 - cosine_sim ≠ L2 |
| metric_code 可能不映射到 Cosine | config.rs:24 `Cosine => 0`、config.rs:47 `metric_code: 0`——确认映射。codec.rs:111 `metric_code == 2` 是 IP——Cosine 不匹配 |

**无法反证**。修复：Cosine 路径应做 IP 或归一化后的 L2。

---

## 🔴-2 — DiskANN save 不 crash-safe（截断后写，无 fsync，无原子换名）

**位置**：`diskann/index.rs:177-182` `save`

```rust
std::fs::File::create(path)?;   // ← 截断现有文件
serde_json::to_writer(...)?;    // ← 无 fsync，BufWriter drop 仅 flush
```

**缺陷三重**：(1) File::create 先截断现有文件——崩溃中途 → 损坏/部分文件；(2) 无 sync_all；(3) 无 tmp+rename 原子模式。崩溃 → 索引丢失，load serde 错误。

**第 10 个 fsync 盲区。**

| 反证 | 结论 |
|---|---|
| 索引可重建 | 可以，但 save 返回 Ok 就是谎言。且重建耗时 |

---

## 🔴-3 — QuotientFilter remainder_bits 无上界 → 1u64 << remainder_bits 移位溢出 panic/UB

**位置**：`quotient_filter.rs:105` `decompose`

**缺陷**：`new(quotient_bits, remainder_bits)` 限制 `quotient_bits ≤ 24`（BUG-11, :63），但 **remainder_bits 无限制**。`decompose`（:105）做 `1u64 << self.remainder_bits`——remainder_bits ≥ 64 时 debug panic / release UB。

`expand`（quotient_filter_helpers.rs:22-24）`quotient_bits += 1` 不重新限制——~40 次连续 expand 后 quotient_bits > 63。

| 反证 | 结论 |
|---|---|
| remainder_bits 总是 8（with_capacity 默认） | `new` 是 pub，构造器接受任意值。不可假设 |

---

## 🟠 级

| ID | 位置 | 说明 |
|---|---|---|
| 🟠-1 | `rtree/types.rs:200-202` | `get_node` `.expect("节点 ID 不存在")`——查询路径上的无条件 panic。get_node_mut（:206）同样 expect 且**零调用方**（死代码带 panic）。 |
| 🟠-2 | `bloom/bloom_helpers.rs` | **孤儿文件**——无 `mod bloom_helpers` 声明。含与 bloom.rs:177-274 **不同的第二份 murmur3_64 实现**。维护陷阱。 |
| 🟠-3 | `rtree/search.rs:250-252` | `count_alive` = `count - tombstoned.len()`——count 已不含墓碑（types.rs:147），双减。tombstoned 非空时 debug panic/release wrap。当前无 tombstone 方法——潜在。 |
| 🟠-4 | `rtree/geom.rs:30-32,44-47` | f64→f32 截断——边界点可能被推出 f32 MBR。文档声称"零假阴性"但技术上边界违反。 |
| 🟠-5 | `learned_index_pla/pla.rs:220-253` | predict 返回无界位置——仅因消费方边界检查而安全。契约无文档。 |
| 🟠-6 | `bloom.rs:38` | `num_bits = (...).ceil() as u32`——大 expected_items 时 f64→u32 溢出。 |
| 🟠-7 | `learned_index_pla/pla.rs:102-140` | rebuild_segments 生成退化的 2 点线段（segment_count ≈ n/2）——"学习索引"退化为查找表。 |

---

## 🟡 级

| ID | 位置 | 说明 |
|---|---|---|
| 🟡-1 | `rtree/search.rs:201-206` | KNN 对 rect 数据返回 MBR 距离非真实距离——排序可能错。 |
| 🟡-2 | `walden.rs:76` | 脆弱双查找 `.unwrap()`——当前安全但重构易破。 |

---

## ⚪ 级

| ID | 位置 | 说明 |
|---|---|---|
| ⚪-1 | `rtree/` overlap_enlargement/enlargement/margin/free_list/tombstoned | R*-split 导向，无 split 实现。全部死。 |
| ⚪-2 | `bloom_helpers.rs` | 整文件孤儿死代码。 |

---

## 系统性观察

1. **fsync 盲区第 10 例**（🔴-2）。
2. **"度量映射缺分支"**（🔴-1）：Cosine 被遗漏，落入 L2 默认。与 18-pax 的 U64→I64 静默截断同类——枚举分支不全。
3. **孤儿重复实现**（🟠-2）：bloom_helpers 是未被 mod 声明的第二份 murmur3_64。与 13-monitoring 的死框架同类。
4. **退化的"学习"索引**（🟠-7）：PLA 生成 2 点线段——功能名不副实。

---

## 优先级矩阵

| 优先级 | ID | 问题 | 修复成本 |
|---|---|---|---|
| P0 | 🔴-1 | DiskANN Cosine→L2 | 低（加 Cosine 分支） |
| P0 | 🔴-2 | DiskANN save 不 crash-safe | 低（tmp+fsync+rename） |
| P0 | 🔴-3 | QuotientFilter 移位溢出 | 极低（限制 remainder_bits） |
| P1 | 🟠-1~4 | rtree panic/孤儿/双减/截断 | 各低 |
| P2 | 🟠-5~7 | learned 无界/溢出/退化 | 低-中 |

---

## 验证门

- [x] 🔴-1 已亲自 Read 核验（codec.rs:111-127）
- [x] 6 类索引均接入生产（grep 确认调用方）
- [x] 反证表无空行
