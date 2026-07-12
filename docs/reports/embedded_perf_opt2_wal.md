# OPT-2: WAL 自适应 eMMC 刷盘策略

> 优先级: P0
> 代码量: ~30 行
> 涉及文件: `storage/wal/group_commit.rs`
> 预期收益: 随机小写 +50-100%

---

## 实施步骤

### 1. 新增 FlushStrategy 枚举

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

### 2. 添加 should_flush 方法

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

### 3. 替换刷盘逻辑

```rust
// 原代码: if self.last_flush.elapsed() >= Duration::from_millis(100) { ... }
// 替换为:
if self.should_flush(self.pending_bytes) {
    self.flush()?;
}
```

---

## 验证方法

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

## 验收标准

| 测试项 | 优化前 | 优化后 | 提升 |
|--------|--------|--------|------|
| 随机小写 (100B x 1000次) | | | +50% |
| WAL 写入放大 | | | -30% |
