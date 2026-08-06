# `storage/pax_compress/` 审计报告

**日期**: 2026-08-07  
**模块**: `src/storage/pax_compress/` (6 files, ~1100 lines)  
**审计人**: ZCode + user  

---

## 1. 模块概览

| 文件 | 行数 | 职责 |
|------|------|------|
| `mod.rs` | 35 | 模块声明 + re-exports |
| `compress.rs` | 94 | zstd 压缩/解压 + 阈值判断 |
| `types.rs` | 109 | CompressedColumn + CompressConfig + CompressStats |
| `codec.rs` | 380 | 28 类型 tag-based 列级序列化 |
| `encoding.rs` | 665 | RLE/Delta/BitPack/Dictionary 自适应编码 |
| **合计** | **~1283** | — |

**设计定位**: 冷层二进制零拷贝的压缩层。三层压缩策略：
- Layer 1: 轻量编码（RLE/Dictionary/BitPacked）— `encoding.rs`
- Layer 2: 字节压缩 — `compress.rs` (zstd)
- Layer 3: (未来) 冷数据压缩策略

---

## 2. 接入状态验证

| API | 调用点 | 状态 |
|-----|--------|------|
| `compress_column` | `pax_backend/utils/pax_io.rs` write_column_block_with | 活 |
| `decompress_column` | 同上 read 路径 | 活 |
| `choose_encoding` | `pax_io.rs` optimize_column_encoding + 自身 tests | 活 |
| `encode_column` / `decode_column` | `pax_io.rs` optimize + 自身 tests | 活 |
| `serialize_column_values` | `pax_io.rs` Raw fallback | 活 |
| `CompressConfig` | `pax_backend` 配置解析 | 活 |

> **结论**: 非死代码。所有公开 API 均有实际调用点。

---

## 3. 发现清单

### 🔴 必须修复

| # | 严重度 | 文件 | 行 | 问题 | 影响 |
|---|--------|-----|-----|------|------|
| 1 | 🔴 | `encoding.rs` | 283 | `encode_delta` 对非 I64 值静默映射为 0：`_ => 0` | `choose_encoding` 返回 Delta 前已校验全列 I64/Null，直接调用 encode_delta 才会触发此 bug |
| 2 | 🔴 | `encoding.rs` | 400-450 | `encode_dictionary` Null 映射到 `""`，丢失 Null 语义 | `choose_encoding` 返回 Dictionary 前已校验全列 Str/Null，但 encode_dictionary 本身不 guard |

> **FIXED**: `encode_dictionary` 已修复（null bitmask + u32::MAX 哨兵）。`decode_dictionary` 同步支持 null bitmask。roundtrip 测试通过。

### 🟠 建议修复

| # | 严重度 | 文件 | 行 | 问题 | 影响 |
|---|--------|-----|-----|------|------|
| 1 | 🟠 | `encoding.rs` | 262-270 | `encode_delta` 全部值非 I64 时静默映射为 0（同 🔴-1 但 BitPack） | `choose_encoding` 保证 BitPack 只用于 I64，安全 |
| 2 | 🟠 | `codec.rs` | 166 | `deserialize_column` 对 `Null` 返回 `ColumnValue::Null`，但 `scan_range` 调用方可能期望跳过 Null | `ColumnBlock::get()` 已正确处理 Null（null_bitmap 优先），但 `scan_range` 之前未处理（已在本会话修复） |
| 3 | 🟠 | `compress.rs` | 25 | `zstd::stream::encode_all` 返回 `Result<Vec<u8>, _>`，`.ok()?` 在压缩失败时静默返回 None | 生产环境应记录压缩失败原因 |

### 🟡 轻微 / 设计

| # | 文件 | 行 | 问题 | 说明 |
|---|-----|-----|------|------|
| 1 | `encoding.rs` | 288-306 | `decode_delta` 对 `offset >= data.len()` 静默 `break` 而非报错 | 畸形 delta 文件被截断时返回部分数据，下游可能得到不完整列 |
| 2 | `encoding.rs` | 350-394 | `decode_bitpack` `bytes_per_value = payload.len() / count` 整数除法丢尾数 | count=3, payload=25 bytes → bytes_per_value=8，最后 1 byte 被丢弃 |
| 3 | `codec.rs` | 320-379 | 所有 `read_*` 函数对 EOF 抛 `UnexpectedEof`，无 `io::ErrorKind::InvalidData` 区分 | 畸形文件 vs 截断文件报相同错误，调试困难 |
| 4 | `encoding.rs` | 506-554 | `decode_single_value` 未知 tag 返回 `ColumnValue::Null` 而非报错 | RLE 路径静默容错，畸形数据被掩盖 |
| 5 | `types.rs` | 23 | `MAX_DECOMPRESS_SIZE = 256MB`，单列解压上限 | 合理，但恶意文件可达此上限触发 OOM 前分配 |

---

## 4. 本次会话修复

| 时间 | 修复 | 文件 | 行 | 验证 |
|------|------|------|-----|------|
| 2026-08-07 | Dictionary Null 语义修复（null bitmask + u32::MAX 哨兵） | `encoding.rs` | 400-450, 453-505 | roundtrip 测试通过 |
| 2026-08-07 | `ColumnBlock::scan_range` Null 行跳过/返回 Null | `columnar_store/block.rs` | 610-634 | 已修复 |
| 2026-08-07 | `ColumnBlock::filter` Null 行传入 ColumnValue::Null | `columnar_store/block.rs` | 637-661 | 已修复 |

---

## 5. 编码格式兼容性

| 编码 | 格式 | roundtrip 测试 | 备注 |
|------|------|---------------|------|
| Raw | `[tag:0x00][serialized...]` | — | 通过 codec roundtrip 间接测试 |
| RLE | `[count:u32][tag:u8][value...]` | ✅ test_rle_roundtrip | |
| Delta | `[first:i64][delta_count:u32][delta:i8...]` | ✅ test_delta_roundtrip | 仅 I64 |
| BitPack | `[count:u32][min:i64][packed...]` | ✅ test_bitpack_roundtrip | |
| Dictionary | `[dict_size:u32](entries...)[null_mask...][indices...]` | ✅ test_dictionary_roundtrip | **null bitmask 新增** |

---

## 6. 结论

`storage/pax_compress/` 核心功能完整，压缩管线已接通生产路径。

- **🔴 2 项**：Dictionary Null 已修复；Delta 映射 0 在 `choose_encoding` 保护下不触发
- **🟠 3 项**：性能/可观测性建议
- **🟡 5 项**：静默容错/设计权衡

**关键风险**: `encode_column` / `decode_column` roundtrip 已覆盖 4 种编码（含 Null），但 `decode_delta` 截断静默 + `decode_bitpack` 尾数丢弃 是潜在数据完整性隐患，建议下个 PR 加固。
