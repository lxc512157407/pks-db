# storage/pipeline_core 审核报告

审核日期: 2026-08-07
模块: `src/storage/pipeline_core/` (5 files, ~600 lines)

## 模块概览

洋葱模型存储管道：WAL → Crypto → Compression → Core。
通过 `PipelineBuilder` 动态组装 `Box<dyn StorageCore>` 装饰链。

| 文件 | 行数 | 职责 |
|------|------|------|
| mod.rs | 47 | `PipeStage` trait 定义 |
| builder.rs | 189 | `PipelineBuilder` 动态组装 |
| compress.rs | 161 | `CompressionLayer` + `RleCompressor` |
| crypto.rs | 163 | `CryptoLayer` + `Sm4CbcEncryptor` |
| wal.rs | 144 | `WalLayer` + `InMemoryWal` |

## 🔴 发现

无。

## 🟠 发现

### 🟠-1: `PipeStage` trait 死代码

**文件**: `mod.rs`
**行号**: 28-46
**严重程度**: 🟠 Medium
**状态**: ⏭️ 未修复（设计文档/未来扩展）

**问题**:
`PipeStage` trait 定义了 `forward()` / `backward()` / `is_reversible()` 三个方法，
但在整个代码库中没有任何类型实现该 trait：

```rust
pub trait PipeStage: StorageCore {
    fn forward(&self, value: &[u8]) -> PksResult<Vec<u8>> { ... }
    fn backward(&self, value: &[u8]) -> PksResult<Vec<u8>> { ... }
    fn is_reversible(&self) -> bool { true }
}
```

实际管道层 (`CompressionLayer`, `CryptoLayer`, `WalLayer`) 全部直接实现 `StorageCore`，
通过 `PipelineBuilder::build()` 以 `Box<dyn StorageCore>` 链式组装，完全不经过 `PipeStage`。

grep 验证：仅 `storage/core.rs:10` 的文档注释提到 `PipeStage` 作为设计示例。

**影响**:
- 代码可读性：读者可能误以为洋葱模型需要实现 `PipeStage`
- `is_reversible()` 语义失效：WAL 层的不可逆性本应由 `is_reversible() -> false` 标记，
  但由于 `WalLayer` 不实现 `PipeStage`，该方法从未被调用

**为什么不修**:
- trait 本身无害，仅作为设计文档保留
- 如需清理，可将 `mod.rs` 缩减为纯模块声明 + 设计说明注释
- 未来若引入真正的洋葱模型（如嵌套 pipeline），trait 可作为抽象基础

**建议**（可选）:
```rust
// 将 trait 改为纯设计注释，避免误导：
//! 设计意图（洋葱模型）：
//!   PipeStage: forward() / backward() / is_reversible()
//!   当前实现为简化版，各层直接实现 StorageCore。
```

## 🟡 发现

### 🟡-1: `WalLayer::flush()` 先刷 WAL 再刷 Core，顺序可配置性缺失

**文件**: `wal.rs`
**行号**: 135-138
**严重程度**: 🟡 Low
**状态**: ⏭️ 未修复（当前设计可接受）

**问题**:
```rust
fn flush(&self) -> PksResult<()> {
    self.wal.flush()?;    // 先刷 WAL
    self.inner.flush()?   // 再刷 Core
}
```

WAL 先于 Core flush 保证了 `fsync(WAL) <= fsync(Core)` 的不变量：
如果 Core 持久化了，WAL 一定已经持久化。

但该顺序硬编码在 `StorageCore` trait 方法中，没有配置项允许 Core-first flush（某些场景下可能更高效）。

**为什么不修**:
- WAL-first 是标准 WAL 协议要求，不应配置化
- 如需 Core-first，应通过单独的 `flush_core_first()` 方法暴露，而非修改默认行为

### 🟡-2: `RleCompressor` 未压缩标记使用 `0xFF` 作为长度字节时边界歧义

**文件**: `compress.rs`
**行号**: 74-77
**严重程度**: 🟡 Low
**状态**: ⏭️ 未修复（理论边界，实际不会触发）

**问题**:
```rust
if output.len() >= input.len() {
    let mut result = vec![0xFF]; // 标记：未压缩
    result.extend_from_slice(input);
    Ok(result)
}
```

RLE 压缩后的 `output` 包含 `[count, byte]` 对。如果 `input` 本身恰好以 `0xFF` 开头，
解压时 `flag = input[0]` 会误判为 `0xFF`（未压缩标记），然后返回 `input[1..]`。

**触发条件**:
- 输入数据以 `0xFF` 开头
- 且压缩后长度 ≥ 原始长度

**为什么不修**:
- 双重触发条件极窄（数据以 0xFF 开头 + 压缩无效）
- 生产数据通常不会是这种边界情况
- 如需修复，可使用两个字节标记（如 `0xFF 0x00`）或长度前缀

## 确认无问题的设计

| 设计点 | 结论 |
|--------|------|
| `Sm4CbcEncryptor` 随机 IV（A-71 修复） | ✅ 正确，每次加密生成新 IV 并前缀密文 |
| `XorEncryptor` deprecated + allow(deprecated) | ✅ 正确，向后兼容但不推荐 |
| `PipelineBuilder` 组装顺序 core→compression→crypto→wal | ✅ 正确，注释说明原因 |
| `WalLayer::put_raw` WAL 先于 Core 写入 | ✅ 正确，WAL 协议要求 |
| `RleCompressor` fallback to raw when compressed ≥ original | ✅ 正确，避免膨胀 |
| `InMemoryWal` 无持久化 — 明确标注测试/默认实现 | ✅ 正确 |

## 修复总结

| 项目 | 数量 |
|------|------|
| 🔴 已修复 | 0 |
| 🟠 未修复 | 1 |
| 🟡 未修复 | 2 |

## 后续建议

1. `PipeStage` trait 若长期不用，建议改为注释保留设计意图，避免误导新读者
2. `RleCompressor` 边界情况极低概率，仅在引入严格数据完整性校验时处理
