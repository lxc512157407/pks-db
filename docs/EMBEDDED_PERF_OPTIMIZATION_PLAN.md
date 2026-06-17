# PKS-DB 嵌入式性能优化实施计划

> 生成日期: 2026-06-17
> 目标平台: ARM64 嵌入式 (eMMC)
> 总代码量: ~400 行
> 预期总收益: 读 +30% / 写 +50-100% / 向量搜索 +30-50% / 内存 -30%

---

## 📋 优化总览

| ID | 优化项 | 优先级 | 代码量 | 涉及文件 | 状态 |
|-----|--------|--------|-------|---------|------|
| **OPT-1** | mmap madvise 预取策略 | P0 | ~50 行 | `storage/bitcask/vlog/segment.rs` + `storage/bitcask/journal/core.rs` | 📋 待实施 |
| **OPT-2** | WAL 自适应 eMMC 刷盘 | P0 | ~30 行 | `storage/wal/group_commit.rs` | 📋 待实施 |
| **OPT-3** | ARM NEON 向量距离计算 | P1 | ~100 行 | 新增 `storage/vector/distance_neon.rs` + `Cargo.toml` | 📋 待实施 |
| **OPT-4** | eMMC 物理对齐写入 | P1 | ~20 行 | `storage/bitcask/journal/core.rs` | 📋 待实施 |
| **OPT-5** | 向量零预处理管道 | P1 | ~30 行 | `storage/vector/store/features.rs` | 📋 待实施 |
| **OPT-6** | 查询预算控制 | P2 | ~50 行 | `storage/vector/hnsw/search.rs` | 📋 待实施 |
| **OPT-7** | Prepared Filter Plan Cache | P2 | ~80 行 | `executor/mod.rs` + `protocol/request.rs` | 📋 待实施 |
| **OPT-8** | 内存布局优化 (SmallVec) | P2 | ~50 行 | `storage/vector/mod.rs` + `Cargo.toml` | 📋 待实施 |

---

## 🚀 OPT-1: mmap madvise 预取策略

### 实施步骤

#### 1. 新增 ScanMode 枚举

**文件**: `src/storage/bitcask/vlog/segment.rs` 顶部添加：

```rust
/// mmap 扫描模式提示（优化 eMMC 预取）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanMode {
    /// 点查模式：禁用预读，减少带宽浪费
    PointLookup,
    /// 全表扫描：启用内核预读，最大化 eMMC 顺序读性能
    FullScan,
    /// 范围扫描：适度预读
    RangeScan,
}
```

#### 2. 添加 advise_access_pattern 方法

```rust
impl VlogSegment {
    /// 根据扫描模式设置 mmap 预取策略（eMMC 性能优化）
    ///
    /// # Safety
    /// 使用 libc madvise，不安全但无内存安全问题
    pub(crate) fn advise_access_pattern(&self, mode: ScanMode) -> std::io::Result<()> {
        use libc::{madvise, MADV_WILLNEED, MADV_SEQUENTIAL, MADV_RANDOM};
        
        let mmap = self.mmap_state.load();
        if mmap.is_empty() {
            return Ok(());
        }
        
        let advice = match mode {
            ScanMode::PointLookup => MADV_RANDOM,
            ScanMode::FullScan => MADV_SEQUENTIAL | MADV_WILLNEED,
            ScanMode::RangeScan => MADV_WILLNEED,
        };
        
        unsafe {
            let ret = madvise(
                mmap.as_ptr() as *mut _,
                mmap.len(),
                advice
            );
            if ret != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }
}
```

#### 3. 接入主流程

**点查路径**（`engine/get.rs` 开头）：
```rust
// 点查前禁用预读
self.vlog.advise_access_pattern(ScanMode::PointLookup)?;
```

**全表扫描路径**（`engine/scan.rs` 开头）：
```rust
// 全表扫描前启用顺序预读
self.vlog.advise_access_pattern(ScanMode::FullScan)?;
```

**范围扫描路径**（`engine/scan.rs` 范围查询开头）：
```rust
self.vlog.advise_access_pattern(ScanMode::RangeScan)?;
```

### 验证方法

```bash
# 编译验证
cargo build --release --target aarch64-unknown-linux-gnu 2>&1 | grep -E "(error|warning)"

# 性能验证
# 1. 全表扫描性能
time cargo test --release scan_full_table -- --nocapture 2>&1 | grep "scan time"

# 2. 点查性能
time cargo test --release point_get_benchmark -- --nocapture 2>&1 | grep "get time"
```

**预期指标**：
- 全表扫描：+30%
- 点查：无明显变化（内存带宽减少）

---

## 🚀 OPT-2: WAL 自适应 eMMC 刷盘策略

### 实施步骤

#### 1. 新增 FlushStrategy 枚举

**文件**: `src/storage/wal/group_commit.rs` 顶部添加：

```rust
/// eMMC 友好的刷盘策略
#[derive(Debug, Clone, Copy)]
pub enum FlushStrategy {
    /// 固定周期刷盘（默认，向后兼容）
    Fixed { interval_ms: u64 },
    /// 自适应：凑够 eMMC 擦除块大小才刷盘
    /// 
    /// eMMC 写小于 4KB 时会触发 Read-Modify-Write，性能极差
    Adaptive {
        target_block_size: usize,   // eMMC 擦除块大小，默认 4096
        max_wait_ms: u64,           // 最大等待时间，防止饿死
    },
}

impl Default for FlushStrategy {
    fn default() -> Self {
        // 嵌入式默认自适应策略
        FlushStrategy::Adaptive {
            target_block_size: 4096,
            max_wait_ms: 100,
        }
    }
}
```

#### 2. 添加 should_flush 方法

```rust
impl GroupCommitWal {
    /// 自适应刷盘决策逻辑
    fn should_flush(&self, pending_bytes: usize) -> bool {
        match self.strategy {
            FlushStrategy::Fixed { interval_ms } => {
                self.last_flush.elapsed().as_millis() as u64 >= interval_ms
            }
            FlushStrategy::Adaptive { target_block_size, max_wait_ms } => {
                let elapsed = self.last_flush.elapsed().as_millis() as u64;
                // 凑够 eMMC 擦除块 OR 超时必须刷
                pending_bytes >= target_block_size || elapsed >= max_wait_ms
            }
        }
    }
}
```

#### 3. 替换刷盘逻辑

```rust
// 原代码: if self.last_flush.elapsed() >= Duration::from_millis(100) { ... }
// 替换为:
if self.should_flush(self.pending_bytes) {
    self.flush()?;
}
```

### 验证方法

```bash
# 编译验证
cargo build --release 2>&1 | grep -E "(error|warning)"

# 性能验证
# 1. 随机小写性能
time cargo test --release wal_small_write_bench -- --nocapture 2>&1 | grep "write time"

# 2. 写入放大统计
# 观察 WAL 文件大小与实际写入量比率
```

**预期指标**：
- 随机小写（< 4KB）：+50-100%
- WAL 写入放大：降低 30%

---

## ⚡ OPT-3: ARM NEON 向量距离计算

### 实施步骤

#### 1. 新增 NEON 距离文件

**文件**: `src/storage/vector/distance_neon.rs`

```rust
//! ARM NEON SIMD 向量距离计算优化
//! 
//! 仅在 aarch64 平台启用，通过 feature flag "neon" 控制
//! 预期收益：向量距离计算 +30-50%

#[cfg(target_arch = "aarch64")]
use std::arch::aarch64::*;

/// NEON 优化的余弦距离计算
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
pub unsafe fn cosine_distance_neon(a: &[f32], b: &[f32]) -> f32 {
    let len = a.len();
    let mut sum = 0.0f32;
    let mut i = 0;
    
    // 每次处理 4 个 f32 = 128-bit NEON 寄存器
    while i + 3 < len {
        let va = vld1q_f32(a.as_ptr().add(i));
        let vb = vld1q_f32(b.as_ptr().add(i));
        let prod = vmulq_f32(va, vb);
        
        // NEON 向量横向相加
        sum += vgetq_lane_f32::<0>(prod)
             + vgetq_lane_f32::<1>(prod)
             + vgetq_lane_f32::<2>(prod)
             + vgetq_lane_f32::<3>(prod);
        
        i += 4;
    }
    
    // 剩余标量处理
    while i < len {
        sum += a[i] * b[i];
        i += 1;
    }
    
    1.0 - sum
}

/// NEON 优化的 L2 欧氏距离计算
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
pub unsafe fn l2_distance_neon(a: &[f32], b: &[f32]) -> f32 {
    let len = a.len();
    let mut sum = 0.0f32;
    let mut i = 0;
    
    while i + 3 < len {
        let va = vld1q_f32(a.as_ptr().add(i));
        let vb = vld1q_f32(b.as_ptr().add(i));
        let diff = vsubq_f32(va, vb);
        let sq = vmulq_f32(diff, diff);
        
        sum += vgetq_lane_f32::<0>(sq)
             + vgetq_lane_f32::<1>(sq)
             + vgetq_lane_f32::<2>(sq)
             + vgetq_lane_f32::<3>(sq);
        
        i += 4;
    }
    
    while i < len {
        let diff = a[i] - b[i];
        sum += diff * diff;
        i += 1;
    }
    
    sum.sqrt()
}

/// 标量 fallback（x86 平台或 NEON 未启用）
#[cfg(not(target_arch = "aarch64"))]
pub fn cosine_distance_neon(a: &[f32], b: &[f32]) -> f32 {
    super::distance::cosine_distance(a, b)
}

#[cfg(not(target_arch = "aarch64"))]
pub fn l2_distance_neon(a: &[f32], b: &[f32]) -> f32 {
    super::distance::l2_distance(a, b)
}
```

#### 2. 修改 Cargo.toml feature

```toml
[features]
neon = []
default = []
```

#### 3. 接入 HNSW 搜索

在 `storage/vector/hnsw/search.rs` 中替换距离调用：

```rust
#[cfg(feature = "neon")]
use super::distance_neon::cosine_distance_neon;

#[cfg(not(feature = "neon"))]
use super::distance::cosine_distance;

// 搜索函数内替换
let distance = unsafe { cosine_distance_neon(&vector, &node.vector) };
```

### 验证方法

```bash
# 开启 NEON 编译
RUSTFLAGS="-C target-feature=+neon" cargo build --release --target aarch64-unknown-linux-gnu 2>&1 | grep -E "(error|warning)"

# 性能验证
cargo bench --features neon vector_distance -- --nocapture 2>&1 | grep "distance time"

# 正确性验证
cargo test --features neon vector_distance_correctness -- --nocapture
```

**预期指标**：
- ARM 平台向量距离计算：+30-50%

---

## ⚡ OPT-4: eMMC 物理对齐写入

### 实施步骤

**文件**: `src/storage/bitcask/journal/core.rs`

```rust
impl Journal {
    /// 确保写入偏移对齐到 eMMC 页大小
    ///
    /// eMMC 未对齐写入会触发 Read-Modify-Write，性能极差
    pub(crate) fn ensure_alignment(&mut self) -> std::io::Result<()> {
        let pos = self.file.stream_position()?;
        // eMMC 通常页大小 512/4096，取 512 通用
        let align = 512; 
        let rem = pos % align;
        if rem != 0 {
            let padding = align - rem;
            self.file.write_all(&vec![0u8; padding as usize])?;
        }
        Ok(())
    }
}

// 在 flush() 方法开头调用对齐
pub fn flush(&mut self) -> std::io::Result<()> {
    self.ensure_alignment()?;
    // 原有刷盘逻辑...
}
```

### 验证方法

```bash
# 编译验证
cargo build --release 2>&1 | grep -E "(error|warning)"

# 性能验证（小写入）
cargo bench -- wal_alignment_test -- --nocapture 2>&1 | grep "write time"

# 验证文件偏移对齐
# 观察 WAL 文件大小是否为 512 倍数
```

**预期指标**：
- 随机小写性能：+40-60%

---

## ⚡ OPT-5: 向量零预处理管道

### 实施步骤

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

### 验证方法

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

## 💾 OPT-6: 查询预算控制

### 实施步骤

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

### 验证方法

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

## 💾 OPT-7: Prepared Filter Plan Cache

### 实施步骤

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

### 验证方法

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

## 💾 OPT-8: 内存布局优化 (SmallVec)

### 实施步骤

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

### 验证方法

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

## 📊 整体性能验证计划

### 基准测试套件

```bash
# 全量基准测试
cargo bench --features neon -- --nocapture 2>&1 | tee bench_results.txt

# 输出结果对比模板
cat > perf_report.md << 'EOF'
# 嵌入式性能优化前后对比

| 测试项 | 优化前 | 优化后 | 提升 |
|--------|--------|--------|------|
| 全表扫描 | | | |
| 随机点查 | | | |
| 小写入 (<4KB) | | | |
| 向量搜索 (dim=64) | | | |
| HNSW 内存占用 | | | |

## 总结
EOF
```

### 自动化验证脚本

```bash
#!/bin/bash
# scripts/run_embedded_bench.sh

set -e

echo "=== PKS-DB 嵌入式性能优化验证 ==="

# OPT-1: mmap madvise
echo ""
echo "1. 验证 mmap madvise..."
cargo test --features neon mmap_advice --release -- --nocapture 2>&1 | grep -E "(scan|get)"

# OPT-2: WAL 自适应刷盘
echo ""
echo "2. 验证 WAL 自适应刷盘..."
cargo test --features neon wal_adaptive --release -- --nocapture 2>&1 | grep "write"

# OPT-3: NEON 向量距离
echo ""
echo "3. 验证 NEON 向量距离..."
cargo test --features neon vector_distance --release -- --nocapture 2>&1 | grep "distance"

# OPT-4: eMMC 对齐写入
echo ""
echo "4. 验证 eMMC 对齐写入..."
cargo test --features neon emmc_alignment --release -- --nocapture 2>&1 | grep "alignment"

# OPT-5: 向量零预处理
echo ""
echo "5. 验证向量零预处理..."
cargo test --features neon vector_normalized --release -- --nocapture 2>&1 | grep "normalized"

echo ""
echo "=== 全部验证完成 ==="
```

---

## 🎯 验收标准

| 优化项 | 验收标准 | 测量方法 |
|--------|---------|---------|
| **OPT-1 mmap madvise** | 全表扫描 +20% | 10 万行扫描时间对比 |
| **OPT-2 WAL 自适应** | 小写入 +50% | 1000 次 100B 写入耗时对比 |
| **OPT-3 NEON 向量** | 距离计算 +30% | dim=64 向量 1 万次搜索时间 |
| **OPT-4 eMMC 对齐** | 小写入 +40% | 4KB 以下随机写入耗时 |
| **OPT-5 零预处理** | 向量搜索 -5% | 带 $vector_normalized 字段 vs 不带 |
| **OPT-6 预算控制** | CPU 峰值 < 80% | top 监控单核使用率 |
| **OPT-7 Filter Cache** | 复杂过滤 -30% | 5 个条件的查询延迟 |
| **OPT-8 SmallVec** | 内存 -20% | heaptrack 内存快照对比 |

---

## 📝 实施记录模板

```markdown
## OPT-X 实施记录

### 日期: 2026-XX-XX

### 修改文件
- `file1.rs` L123-L145
- `file2.rs` L10-L30

### 变更内容
简要描述代码改动...

### 编译验证
✅ cargo build --release 无错误

### 性能验证
- 优化前: X µs
- 优化后: Y µs
- 提升: Z%

### 回归测试
✅ cargo test 全部通过
```

---

**文档完成**。现在开始逐个接入代码！从 P0 开始。
