# OPT-1: mmap madvise 预取策略

> 优先级: P0
> 代码量: ~50 行
> 涉及文件: `storage/bitcask/vlog/segment.rs` + `storage/bitcask/journal/core.rs`
> 预期收益: 全表扫描 +30%

---

## 实施步骤

### 1. 新增 ScanMode 枚举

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

### 2. 添加 advise_access_pattern 方法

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

### 3. 接入主流程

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

---

## 验证方法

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

## 验收标准

| 测试项 | 优化前 | 优化后 | 提升 |
|--------|--------|--------|------|
| 全表扫描 (10万行) | | | +20% |
| 点查延迟 | | | 无明显变化 |
