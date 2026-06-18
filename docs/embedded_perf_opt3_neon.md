# OPT-3: ARM NEON 向量距离计算

> 优先级: P1
> 代码量: ~100 行
> 涉及文件: 新增 `storage/vector/distance_neon.rs` + `Cargo.toml`
> 预期收益: 向量距离计算 +30-50%

---

## 实施步骤

### 1. 新增 NEON 距离文件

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

### 2. 修改 Cargo.toml feature

```toml
[features]
neon = []
default = []
```

### 3. 接入 HNSW 搜索

在 `storage/vector/hnsw/search.rs` 中替换距离调用：

```rust
#[cfg(feature = "neon")]
use super::distance_neon::cosine_distance_neon;

#[cfg(not(feature = "neon"))]
use super::distance::cosine_distance;

// 搜索函数内替换
let distance = unsafe { cosine_distance_neon(&vector, &node.vector) };
```

---

## 验证方法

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

## 验收标准

| 测试项 | 优化前 | 优化后 | 提升 |
|--------|--------|--------|------|
| 向量距离计算 (dim=64, 1万次) | | | +30% |
| 正确性验证 | | | 通过 |
