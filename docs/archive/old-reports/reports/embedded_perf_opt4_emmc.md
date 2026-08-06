# OPT-4: eMMC 物理对齐写入

> 优先级: P1
> 代码量: ~20 行
> 涉及文件: `storage/bitcask/journal/core.rs`
> 预期收益: 随机小写 +40-60%

---

## 实施步骤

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

---

## 验证方法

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

## 验收标准

| 测试项 | 优化前 | 优化后 | 提升 |
|--------|--------|--------|------|
| 随机小写 (<4KB) | | | +40% |
| WAL 文件对齐 | | | 512 倍数 |
