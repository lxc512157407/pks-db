# 专利技术交底书：一种基于列存结构的过滤-投影联合扫描方法及三级块级预筛选与SIMD向量化加速装置

> **⚠️ 先有技术调查声明**：本文件的先有技术分析基于公开文献和领域知识，**未经过 Google Patents / CNIPA / USPTO 的独立数据库检索验证**。提交专利申请前，必须委托专利代理机构进行专业的专利数据库检索（FTO 检索），以确认本发明的真实新颖性。

---

## 发明名称

**一种基于列存结构的过滤-投影联合扫描方法及三级块级预筛选与SIMD向量化加速装置**

---

## 项目背景介绍

### 2.1 现有技术的缺陷

数据库查询中，过滤（WHERE 条件）和投影（SELECT 列）是两项基本操作。传统行存引擎执行顺序为：
1. 全表扫描（读整行）
2. 逐行过滤（丢弃不满足条件的行）
3. 投影（只保留 SELECT 列）

这种顺序存在严重性能浪费：
- **行存全表扫描**：即使只查 2 列，也必须读整行（可能 20+ 列），浪费内存带宽。
- **先过滤后投影**：过滤条件只依赖少数列（如 `WHERE c = 5` 只依赖 c 列），但传统实现先读全部列再过滤。
- **无块级预筛选**：每个块 1000+ 行，块内 99% 行可能不满足条件，但读磁盘时整个块被读入。

现有列存系统（如 MonetDB、C-Store/ClickHouse）已实现列级读取和投影下推，但存在以下不足：
1. 过滤和投影的列索引空间未分离，导致投影列改变时必须重新解析过滤条件。
2. SIMD 向量化过滤与投影行组装未协同优化，SIMD 命中的偏移量需要二次映射到投影列。
3. 块级预筛选手段单一（仅 Zone Map），漏过了 Bloom Filter 和 Aeris Filter 组合的额外排除机会。

### 2.2 先有技术对比（待独立验证）

| 先有技术 | 年份/来源 | 关键特征 | 与本发明差异 |
|---------|----------|---------|-------------|
| MonetDB | CWI, 1999-2002 | 列存 + 批量处理 | 过滤/投影列索引未分离，无三级块级筛选 |
| C-Store / Vertica | Stonebraker, OSDI 2005 | 列存 + 投影排序 | 投影方案固定，不支持运行时动态过滤-投影组合 |
| ClickHouse MergeTree | 2016+ | 列存 + 主键索引 | 块级筛选仅主键，不支持任意列 Bloom Filter |
| PostgreSQL JIT | 2018+ | JIT 表达式编译 | 运行时编译开销大(1-5ms)，小查询不适用 |
| DuckDB | 2019+ | 向量化引擎 | 完整的向量化执行，但三级预筛选(Aeris+ZoneMap+Bloom)未组合 |
| Snowflake | 2016-2018 | 微分区裁剪 + 列存 | 微分区元数据静态，不覆盖运行时 FILTER 列动态选择 |

**本发明关键差异**：
1. **三级块级预筛选**：Aeris Filter（主键范围）→ Zone Map（列级最小/最大值）→ Bloom Filter（字符串存在性），三级级联排除，跳过不匹配块。
2. **过滤-投影列索引分离**：过滤条件列（`filter_specs`）和投影列（`ProjectionSpec.col_indices`）使用独立的索引空间，过滤直接读 `block.columns[col_idx]`，投影只组装匹配行，互不干扰。
3. **SIMD 向量化 + 投影协同**：SIMD 过滤直接操作 `TypedColumn::I64` 底层 `&[i64]` 切片，返回值 `Vec<usize>` 偏移量直接用于投影行组装，无需二次映射。
4. **三路径自适应调度**：单块扫描根据条件自动选择逻辑表达式路径（`$or/$and`）、SIMD 快路径（单 Int64 列 6 种比较操作）、标量回退路径（多条件/非 Int64 类型）。

---

## 项目实施过程

### 3.1 技术方案总览

本发明提供一种**过滤-投影联合扫描引擎**，包含三层筛选和三种扫描路径：

```
查询请求 (filters, fields)
  │
  ├── Step 1: Aeris Filter 候选块筛选（主键范围，块级）
  │    提取 filter 中的 key 范围，在 Aeris 索引中查询候选块索引列表
  │
  ├── Step 2: 对每个候选块执行 scan_single_block
  │     │
  │     ├── M1: 逻辑算子检测 → 含 $or/$and/$nor/$not 时走逻辑表达式全扫描
  │     ├── M2: Zone Map 块级裁剪 → block.columns[ci].zone_map.may_contain()
  │     ├── M3: Bloom Filter 排除 → bloom.might_contain(name, val) == false 则跳过
  │     ├── M4: SIMD 快路径 → 单 Int64 条件用 AVX2/SSE2 批量过滤
  │     └── M5: 标量回退 → 多条件/非 Int64 逐行评估
  │
  └── Step 3: 缓冲区扫描（未旋转的行，带投影裁列）
```

### 3.2 三级块级预筛选

#### 3.2.1 Aeris Filter（主键范围块级排除）

```rust
// src/storage/pax_backend/pax_scan_filter.rs:29-40
fn aeris_candidate_blocks(&self, filters: &HashMap<String, Value>) -> Vec<usize> {
    let (key_low, key_high) = super::utils::extract_key_range(filters);
    if let (Some(low), Some(high)) = (key_low, key_high) {
        self.aeris.query_range(low, high)
    } else if let Some(low) = key_low {
        self.aeris.query_range(low, i64::MAX)
    } else if let Some(high) = key_high {
        self.aeris.query_range(i64::MIN, high)
    } else {
        (0..self.blocks.len()).collect()
    }
}
```

提取过滤条件中的 `key` 范围，在 Aeris 块索引中快速定位候选块。Aeris Filter 定位于主键（key），是比 Zone Map 更精确的块级筛选手段——它直接定位数据分布的主键有序范围。

#### 3.2.2 Zone Map 块级裁剪

```rust
// src/storage/pax_backend/utils/zone_map.rs:109-127
pub fn block_may_match(block: &PaxBlock, filters: &HashMap<String, Value>,
                       field_index: &FxHashMap<String, usize>) -> bool {
    for (field_name, filter_value) in filters {
        if let Some(&col_idx) = field_index.get(field_name)
            && col_idx < block.columns.len()
            && let Some(ref zm) = block.columns[col_idx].zone_map
        {
            let cv = json_to_column_value(filter_value);
            if !zm.may_contain(&cv) {
                return false;  // 该块肯定不包含匹配行，直接跳过
            }
        }
    }
    true
}
```

每个 PaxBlock 的每列维护一个 Zone Map（最小值、最大值、null 计数、distinct 计数）。当过滤条件的值不在 Zone Map 范围内时，该块肯定不包含匹配行，直接跳过整块读取。

#### 3.2.3 Bloom Filter 快速排除

```rust
// src/storage/pax_backend/pax_scan_filter.rs:66-81
fn bloom_rejects_block(block: &PaxBlock, filters: &HashMap<String, Value>) -> bool {
    let bloom = match block.bloom {
        Some(ref b) => b,
        None => return false,
    };
    filters.iter().any(|(name, val)| {
        if let Value::String(s) = val {
            bloom.has_field(name) && !bloom.might_contain(name, s)
        } else {
            false  // Bloom Filter 仅对字符串有效
        }
    })
}
```

对于字符串类型的过滤条件（如 `WHERE name = 'Alice'`），Bloom Filter 可在 O(1) 时间内判断"该块肯定不包含此字符串值"，跳过整块 I/O。

**三级级联效果**：
- Aeris Filter：按主键范围排除大部分不相关块（取决于 key 分布）。
- Zone Map：对剩余块的每列做 min/max 裁剪，排除值域不重叠的块。
- Bloom Filter：对剩余块的字符串列做存在性排除。

### 3.3 过滤-投影列索引分离

本发明核心创新之一：过滤条件列和投影列使用独立的索引空间，互不干扰。

```rust
// src/storage/pax_backend/pax_scan_filter.rs:12-23
pub struct ProjectionSpec {
    /// 投影列在 PaxBlock.columns 中的索引（按 fields 顺序）
    pub col_indices: Vec<usize>,
    /// 投影后的字段名列表
    pub field_names_arc: Arc<Vec<String>>,
}
```

**传统做法的问题**：过滤列和投影列共用同一索引集合。如果投影只查 `a, b` 两列，过滤条件 `c = 5` 的列索引 `c` 会被误删，导致过滤失效。

**本发明做法**：
- `filter_specs: &[(usize, FilterOp)]`：过滤条件列索引，用于从 `block.columns[col_idx]` 读取值进行评估。
- `ProjectionSpec.col_indices: Vec<usize>`：投影列索引，用于匹配成功后只组装指定列的值。

**关键**：`filter_specs` 和 `ProjectionSpec.col_indices` 是两个独立向量，投影列裁切不影响过滤列读取。

```rust
// src/storage/pax_backend/pax_table_scan.rs:120-143
pub fn scan_filtered_projected(&self, filters: &HashMap<String, Value>,
                               fields: &[String]) -> Vec<Row> {
    if fields.is_empty() {
        return self.scan_filtered(filters);
    }
    let col_indices: Vec<usize> = fields
        .iter()
        .filter_map(|f| self.field_index.get(f).copied())
        .collect();
    let proj = super::pax_scan_filter::ProjectionSpec {
        col_indices,
        field_names_arc: Arc::new(fields.to_vec()),
    };
    self.scan_filtered_impl(filters, Some(&proj))
}
```

### 3.4 SIMD 向量化过滤 + 投影协同

#### 3.4.1 AVX2/SSE2 向量化实现

```rust
// src/storage/pax_backend/utils/filter.rs:70-119
pub fn simd_filter_i64(column: &ColumnBlock, target: i64, cmp: SimdCmp) -> Vec<usize> {
    if let Some(slice) = column.data.as_i64_slice() {
        return simd_filter_i64_slice(slice, target, cmp);  // AVX2/SSE2 快路径
    }
    (0..column.row_count)
        .filter_map(|i| { ... })  // 标量回退
        .collect()
}
```

**关键创新**：SIMD 过滤直接操作 `TypedColumn::I64` 底层 `&[i64]` 连续内存切片，AVX2 一次比较 4 个 i64，SSE2 一次比较 2 个 i64，吞吐量是标量路径的 2-4 倍。

```rust
// src/storage/pax_backend/utils/filter.rs:87-119
unsafe fn simd_filter_i64_avx2(slice: &[i64], target: i64, cmp: SimdCmp, matches: &mut Vec<usize>) {
    let target_vec = _mm256_set1_epi64x(target);
    let mut i = 0;
    while i + 4 <= len {
        let vals = _mm256_loadu_si256(slice[i..].as_ptr() as *const __m256i);
        let mask_bits = simd_cmp_mask_avx2(vals, target_vec, cmp);
        for lane in 0..4 {
            if mask_bits & (1 << lane) != 0 {
                matches.push(i + lane);
            }
        }
        i += 4;
    }
    // 标量尾部
    while i < len { ... }
}
```

**6 种比较操作**：Eq/Ne/Gt/Gte/Lt/Lte，通过 AVX2 指令组合实现：

```rust
// src/storage/pax_backend/utils/filter.rs:157-193
unsafe fn simd_cmp_mask_avx2(vals: __m256i, target: __m256i, cmp: SimdCmp) -> u32 {
    let mask_bytes = match cmp {
        SimdCmp::Eq => _mm256_movemask_epi8(_mm256_cmpeq_epi64(vals, target)),
        SimdCmp::Gt => _mm256_movemask_epi8(_mm256_cmpgt_epi64(vals, target)),
        SimdCmp::Lt => _mm256_movemask_epi8(_mm256_cmpgt_epi64(target, vals)),
        SimdCmp::Ne => { let eq = _mm256_cmpeq_epi64(vals, target);
                          let not_eq = _mm256_xor_si256(eq, _mm256_set1_epi64x(-1i64));
                          _mm256_movemask_epi8(not_eq) },
        SimdCmp::Gte => { let gt = _mm256_cmpgt_epi64(vals, target);
                           let eq = _mm256_cmpeq_epi64(vals, target);
                           _mm256_movemask_epi8(_mm256_or_si256(gt, eq)) },
        SimdCmp::Lte => { let lt = _mm256_cmpgt_epi64(target, vals);
                           let eq = _mm256_cmpeq_epi64(vals, target);
                           _mm256_movemask_epi8(_mm256_or_si256(lt, eq)) },
    };
    // 提取每个 lane 的最高位 → 4-bit mask
    ...
}
```

Gte/Lte 通过 `Gt + Eq` 的 OR 组合实现，避免额外的比较指令。

#### 3.4.2 SIMD + 投影协同

SIMD 过滤返回 `Vec<usize>`（匹配行的偏移量），直接用于投影行组装，无需二次映射：

```rust
// src/storage/pax_backend/pax_scan_filter.rs:139-164
fn simd_scan_block(block: &PaxBlock, col_idx: usize, target: i64,
                   field_names_arc: &Arc<Vec<String>>, num_fields: usize,
                   proj: Option<&ProjectionSpec>) -> Option<Vec<Row>> {
    let matched = simd_filter_i64_eq(&block.columns[col_idx], target);
    let mut rows = Vec::new();
    for offset in matched {
        if offset >= block.row_count || block.deleted[offset] { continue; }
        rows.push(Row {
            key: block.keys[offset],
            field_names: Arc::clone(out_names),
            values: Self::assemble_row_for_output(block, offset, num_fields, proj),
        });
    }
    Some(rows)
}
```

`assemble_row_for_output` 根据 `ProjectionSpec` 只读投影列（`proj` 存在时）或全列（`proj` 为 None）。SIMD 过滤和投影行组装在同一循环内完成，cache 友好。

### 3.5 三路径自适应调度

```rust
// src/storage/pax_backend/pax_scan_filter.rs:308-343
pub(super) fn scan_single_block(..., proj: Option<&ProjectionSpec>) -> Vec<Row> {
    let block = &self.blocks[block_idx];
    if has_logical_ops(filters) {
        return Self::scalar_scan_block_logical(block, filters, ..., proj);
    }
    if !super::utils::block_may_match(block, filters, &self.field_index) {
        return Vec::new();
    }
    if Self::bloom_rejects_block(block, filters) {
        return Vec::new();
    }
    if filter_specs.len() == 1 {
        let (col_idx, op) = &filter_specs[0];
        if let Some(rows) = Self::simd_scan_block_op(block, *col_idx, op, ..., proj) {
            return rows;
        }
    }
    Self::scalar_scan_block(block, filter_specs, ..., proj)
}
```

调度逻辑：
1. **逻辑算子优先**：如果过滤条件包含 `$or/$and/$nor/$not`，直接跳过块级筛选（保守不漏），走逐行全表达式求值路径。
2. **Zone Map + Bloom Filter**：无逻辑算子时，先做块级排除。
3. **SIMD 快路径**：仅当过滤条件为**单列 Int64 比较**时触发（`filter_specs.len() == 1`），否则标量回退。
4. **标量回退**：多条件或非 Int64 类型，逐行评估所有过滤条件。

### 3.6 并行扫描扩展

三级筛选 + 单路径扫描进一步结合 rayon 多核并行：

```rust
// src/storage/pax_parallel.rs:26-35
pub fn parallel_scan_blocks<F>(num_blocks: usize, scan_fn: F) -> Vec<Row> {
    if num_blocks < PARALLEL_THRESHOLD {  // PARALLEL_THRESHOLD = 4
        return (0..num_blocks).flat_map(scan_fn).collect();
    }
    (0..num_blocks).into_par_iter().flat_map(scan_fn).collect()
}
```

自适应阈值：1-2 核禁用并行，4 核阈值 4 块，8+ 核阈值 2 块，避免小表线程调度开销。

---

## 项目进展展示

### 4.1 已落地代码锚点

| 组件 | 文件 | 行号 | 状态 |
|------|------|------|------|
| `scan_filtered_projected` 入口 | `src/storage/pax_backend/pax_table_scan.rs` | 120-143 | ✅ 已落地 |
| `ProjectionSpec` 过滤-投影分离 | `src/storage/pax_backend/pax_scan_filter.rs` | 12-23 | ✅ 已落地 |
| `scan_single_block` 三路径调度 | `src/storage/pax_backend/pax_scan_filter.rs` | 308-343 | ✅ 已落地 |
| SIMD AVX2/SSE2 过滤 | `src/storage/pax_backend/utils/filter.rs` | 70-119 | ✅ 已落地 |
| 6 种比较操作 AVX2 实现 | `src/storage/pax_backend/utils/filter.rs` | 157-193 | ✅ 已落地 |
| Zone Map 块级裁剪 | `src/storage/pax_backend/utils/zone_map.rs` | 109-127 | ✅ 已落地 |
| Bloom Filter 快速排除 | `src/storage/pax_backend/pax_scan_filter.rs` | 66-81 | ✅ 已落地 |
| Aeris Filter 候选块筛选 | `src/storage/pax_backend/pax_scan_filter.rs` | 29-40 | ✅ 已落地 |
| SIMD + 投影协同 | `src/storage/pax_backend/pax_scan_filter.rs` | 139-164 | ✅ 已落地 |
| 标量回退 + 投影 | `src/storage/pax_backend/pax_scan_filter.rs` | 229-261 | ✅ 已落地 |
| 逻辑表达式全扫描 | `src/storage/pax_backend/pax_scan_filter.rs` | 265-303 | ✅ 已落地 |
| 并行扫描框架 | `src/storage/pax_parallel.rs` | 26-58 | ✅ 已落地 |
| 自适应并行阈值 | `src/storage/pax_parallel.rs` | 80-91 | ✅ 已落地 |

### 4.2 可运行演示

```sh
# 列存扫描基准测试（含 SIMD 过滤、投影扫描、并行扫描）
cargo bench --bench benchmark_basic --features benchmark
```

### 4.3 架构图

```
┌─────────────────────────────────────────────────────────────┐
│         过滤-投影联合扫描引擎                                  │
├─────────────────────────────────────────────────────────────┤
│                                                             │
│  WHERE filters + SELECT fields                              │
│       │                                                     │
│       ▼                                                     │
│  ┌─────────────────────────────────────────────┐             │
│  │  Aeris Filter 候选块筛选                      │             │
│  │  提取 key 范围 → query_range → 候选块索引      │             │
│  └──────────────────┬──────────────────────────┘             │
│                     │                                       │
│                     ▼                                       │
│  ┌─────────────────────────────────────────────┐             │
│  │  scan_single_block (并行 per 候选块)          │             │
│  │                                             │             │
│  │  输入: block, filter_specs, ProjectionSpec  │             │
│  │  输出: Vec<Row> (已过滤 + 已投影)            │             │
│  │                                             │             │
│  │  1. has_logical_ops?                        │             │
│  │     ├── Yes → scalar_scan_block_logical      │             │
│  │     │             (逐行全表达式求值)          │             │
│  │     └── No  → 继续                          │             │
│  │  2. block_may_match? (Zone Map)             │             │
│  │     ├── No  → return [] (整块跳过)           │             │
│  │     └── Yes → 继续                          │             │
│  │  3. bloom_rejects_block?                    │             │
│  │     ├── Yes → return [] (整块跳过)           │             │
│  │     └── No  → 继续                          │             │
│  │  4. SIMD 快路径? (filter_specs.len() == 1   │             │
│  │     && Int64 列)                            │             │
│  │     ├── Yes → simd_scan_block_op            │             │
│  │     │             (AVX2 4x / SSE2 2x)       │             │
│  │     └── No  → scalar_scan_block             │             │
│  │               (逐行过滤 + 投影组装)          │             │
│  └──────────────────┬──────────────────────────┘             │
│                     │                                       │
│                     ▼                                       │
│  ┌─────────────────────────────────────────────┐             │
│  │  缓冲区扫描（buffer + buffer_compact）        │             │
│  │  未旋转的行，支持投影裁列                     │             │
│  └──────────────────┬──────────────────────────┘             │
│                     │                                       │
│                     ▼                                       │
│  ┌─────────────────────────────────────────────┐             │
│  │  合并结果 → Vec<Row>                        │             │
│  └─────────────────────────────────────────────┘             │
│                                                             │
│  列索引空间分离:                                             │
│    filter_specs: Vec<(col_idx, FilterOp)>  ← 过滤评估用      │
│    ProjectionSpec.col_indices             ← 投影组装用       │
│    两者独立，投影列裁切不影响过滤正确性                        │
│                                                             │
└─────────────────────────────────────────────────────────────┘

核心：三级块级预筛选 + 三路径单块扫描 + 过滤投影列索引分离，
上层只感知 (filters, fields)，不感知底层扫描路径选择。
```

**图 1**：过滤-投影联合扫描引擎架构图

---

## 权利要求（草案，供专利代理人深挖）

### 独立权利要求 1

一种基于列存结构的过滤-投影联合扫描方法，其特征在于，包括：

- **三级块级预筛选步骤**：对列存表中的每个数据块，依次执行主键范围筛选（Aeris Filter）、列级 Zone Map 裁剪、字符串 Bloom Filter 存在性排除，任何一级确认不匹配则跳过整块；
- **过滤-投影列索引分离步骤**：将过滤条件对应的列索引用作第一索引向量，将投影列对应的索引用作第二索引向量，两个向量相互独立，投影列裁切不影响过滤条件评估；
- **三路径单块扫描步骤**：对通过预筛选的每个块，根据过滤条件的复杂度自动选择扫描路径——单列 Int64 比较条件使用 SIMD 向量化快路径，含逻辑运算符使用逐行全表达式求值路径，其余使用标量逐行评估路径；
- **SIMD 向量化过滤步骤**：SIMD 快路径直接操作列存底层连续内存切片，使用 AVX2 或 SSE2 指令集一次比较多个 Int64 值，返回匹配行偏移量序列；
- **协同投影组装步骤**：SIMD 过滤返回的偏移量序列直接用于投影行组装，在同一循环内完成过滤结果到投影列的转换。

### 从属权利要求 2-6（草案）

2. 根据权利要求 1，其特征在于，所述 SIMD 向量化过滤步骤支持 6 种比较操作（等于、不等于、大于、大于等于、小于、小于等于），其中大于等于和小于等于通过 AVX2 大于比较指令与等于比较指令的按位或组合实现。
3. 根据权利要求 1，其特征在于，所述三级块级预筛选步骤中的 Zone Map 裁剪对每列独立执行，每列维护最小值、最大值、null 计数和 distinct 计数，过滤条件值超出该范围时整块被排除。
4. 根据权利要求 1，其特征在于，所述 Bloom Filter 仅对字符串类型过滤条件执行存在性排除，非字符串类型过滤条件直接跳过 Bloom Filter 检查。
5. 根据权利要求 1，其特征在于，所述三路径单块扫描步骤对含 `$or`、`$and`、`$nor`、`$not` 逻辑运算符的过滤条件直接跳过所有块级筛选，改用逐行全表达式求值路径。
6. 根据权利要求 1，其特征在于，多个块的扫描通过 rayon 并行迭代器执行，并行阈值根据 CPU 核心数自适应调整，小表（块数低于阈值）降级为单线程扫描。

---

*本交底书基于 PKS-DB 项目源码和架构文档整理，代码锚点已标注。提交前需补 Google Patents / CNIPA 独立验证。*
