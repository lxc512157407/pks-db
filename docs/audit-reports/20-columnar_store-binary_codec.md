# 审计报告 20 — binary_codec + columnar_store（行序列化 + 列式类型系统）

**范围**：`src/storage/binary_codec/`（6 文件）+ `src/storage/columnar_store/`（7 文件），共 13 文件。
**基线**：master @ 14e094de。
**审查方法**：子代理逐行全读 + 主代理亲自核验全部 🟠 以上。

binary_codec 是行级二进制序列化（FORMAT_V2/V3 被 bitcask_backend serialize 层引用）；columnar_store 是列式存储格式与类型系统（TypedColumn/VarLenBuffer/ColumnBlock）。

---

## 保留勿动（已验证正确）

| 项 | 位置 | 说明 |
|---|---|---|
| 数组/对象 count 校验 | `decoding.rs:118,140` | `count > bytes.len()-pos → None`，阻止放大攻击 |
| 深度守卫 | `decoding.rs:13,25,170,177` | MAX_DECODE_DEPTH=128 / MAX_RECURSION_DEPTH=128，对称 |
| 标签自描述 | `decoding.rs:81,206` | exhaustive match + `_ => None`，无类型混淆 |
| AVX2 unsafe | `block.rs:929-984`、`simd.rs:21,63` | 运行时 `is_x86_feature_detected!` 门控 + 边界守卫 |
| 位移守卫 | `block.rs:804,828,848` | `1u64 << (i % 64)` |
| SmallStr unsafe | `types.rs:64` | 唯一 unsafe；构造器校验 UTF-8 + ≤22B，字段私有，健全 |
| 无 unsafe(其余) | 全部 13 文件 | 仅上述 SmallStr + AVX2 |

---

## 🟠-1 — skip_value 对 Bool/Numeric 标签不校验长度，截断缓冲致 OOB panic

**位置**：`binary_codec/decoding.rs:186-188`

```rust
let tag = bytes[0];
match tag {
    0x00 => Some(1),
    0x01 => Some(2),           // ← Bool: 不校验 bytes.len() >= 2
    0x02..=0x04 => Some(9),   // ← Numeric: 不校验 bytes.len() >= 9
    0x05 => {                  // ← String: 正确校验
        if bytes.len() < 5 { None }
        else {
            let len = u32::from_le_bytes(bytes[1..5].try_into().ok()?) as usize;
            if 5 + len > bytes.len() { None } else { Some(5 + len) }
        }
    }
```

**缺陷**：`skip_value` 对 0x01(Bool) 返回 `Some(2)`、对 0x02~0x04(Numeric) 返回 `Some(9)`，**不校验缓冲是否够长**。而同文件的 `decode_value`（:38,46,57,66）**正确校验** `bytes.len() < 2` / `< 9`。

**铁证**：0x05(String) 分支的注释（:194-196）明确记录了 BUG-6 修复——"声明长度超出实际数据时返回 Some(5+len)，导致 skip_array_values 中 pos+=sz 后越界 panic"。**String 分支已修，Bool/Numeric 分支遗漏了同样的修复。**

**可达性**：两个生产调用方循环使用 `skip_value` 前进 pos：
- `bitcask_backend/serialize/fast_scan.rs:171-172`：`skip_value(&data[pos..])?; pos += consumed;`
- `bitcask/field_index/manager.rs:103-106`：同样模式。

触发条件：磁盘上畸形/损坏的 bitcask 值，其 bitmap 声明的 set 字段数多于 payload 实际包含的。skip_value 在截断的 Bool/Numeric 标签处返回 Some(2)/Some(9) > bytes.len() → 调用方 `pos += consumed` → `&data[pos..]` 越界 panic → **DoS**。

| 反证尝试 | 结论 |
|---|---|
| 调用方 `skip_value(...)?` 的 `?` 会传播 None | `?` 传播的是 `Option::None`。skip_value 返回的是 `Some(2)`（非 None），所以 `?` 不拦截。consumed=2 被加到 pos，下一轮切片越界 |
| 畸形数据不可达 | bitcask 值来自磁盘，文件系统损坏/部分写/恶意注入均可产生。field_index 从用户数据的字段值构建索引，用户可控 |
| decode_value 在同一数据上会先返回 None 阻止进入 skip 循环 | fast_scan 的 V2 投影路径用 skip_value **跳过不需要的字段**（不 decode）。这些字段不被 decode_value 检查，只被 skip_value 检查——而 skip_value 不校验 |

**无法反证**。修复：镜像 decode_value 的守卫：
```rust
0x01 => if bytes.len() >= 2 { Some(2) } else { None },
0x02..=0x04 => if bytes.len() >= 9 { Some(9) } else { None },
```

---

## 🟠-2 — VarLenBuffer 无偏移校验，from_raw/Deserialize 可致 OOB panic

**位置**：`columnar_store/types.rs:89-133`

```rust
pub fn get(&self, i: usize) -> Option<&[u8]> {
    let start = self.offsets[i] as usize;      // :92  offsets 无单调性/上界校验
    let end = self.offsets[i + 1] as usize;    // :93
    Some(&self.bytes[start..end])              // :94  start/end 可越界
}
```

**缺陷**：VarLenBuffer 的 offsets 仅由 `push`（:57-74）维护单调性/上界为**不变量**，**从不校验**。`from_raw`（:130-133）和 derive 的 Deserialize 直接接受任意 offsets。非单调或越界的 offsets 在首次 get/get_str/iter_str 时 `&bytes[start..end]` panic。

ColumnBlock/TypedColumn derive Serialize/Deserialize 并包含 VarLenBuffer。如果列块从持久化/不可信数据反序列化，继承此风险。grep 确认 `from_raw` 当前无生产调用方——**潜在**，但一旦接通即攻击面。

| 反证尝试 | 结论 |
|---|---|
| from_raw 当前无生产调用方 | 正确——但 derive Deserialize 是自动的，任何 serde 反序列化路径都暴露。需确认列块是否经 serde 从磁盘加载 |
| offsets 总是由 push 正确维护 | 仅对运行时构造的 buffer 成立。反序列化路径绕过 push |

**修复**：from_raw/Deserialize 中校验 offsets 单调 + `<= bytes.len()`，或让构造可失败。

---

## 🟠-3 — I4 类型 len() off-by-one，奇数行返回幻影值

**位置**：`columnar_store/types.rs:371,408-425`

**缺陷**：I4 将值打包为半字节（nibble），`from_values` 打包 `ceil(n/2)` 字节。但 `len()`（:371）返回 `buf.len() * 2`——对奇数 n 返回 `n+1`。`get(n)`（:408-425）读取尾部 nibble 返回 `I4(0)` 幻影值而非 `None`。

ColumnBlock 层因 `row_count` 前置检查（block.rs:595）屏蔽了此 bug。但直接使用 TypedColumn 的代码（如 ZeroCopyColumn 的 I4 访问器，虽然它拒绝 I4）可能看到幻影。

| 反证尝试 | 结论 |
|---|---|
| ColumnBlock.get 检查 row_count | 正确——但 TypedColumn::len/get 本身不一致。API 契约破裂 |
| I4 不被直接使用 | ZeroCopyColumn 拒绝 I4；但 TypedColumn 是 pub 的，未来使用者会踩坑 |

**修复**：`len()` 返回 `buf.len()*2 - (trailing_padding ? 1 : 0)` 或显式跟踪逻辑长度。

---

## 🟡 级

| ID | 位置 | 说明 |
|---|---|---|
| 🟡-1 | `decoding.rs:91,152,197,242`、`encoding.rs:68` | `5 + len` / `pos + key_len` 无 `checked_add`。x64 安全（u32::MAX+5 不溢出 u64），但 32 位目标 wrap → 绕过边界检查 → OOB。防御性应用 checked_add。 |
| 🟡-2 | `block.rs:816,825,838,845,861` | `debug_assert!(null_bitmap.len() >= len)` 后 `&null_bitmap[..len]`。release 构建去掉 assert；若 bitmap 与 slice 长度不同步则 panic。应改为 release-safe 回退。 |
| 🟡-3 | `types.rs:59,65,72` | VarLenBuffer::push 的 `self.bytes.len() as u32` 静默截断 >4GiB。边缘但真实。 |
| 🟡-4 | `table.rs:108` | `insert_row` 每行调 `flush_buffer()`——注释确认有意为之（读可见性），但性能陷阱。 |
| 🟡-5 | `batch_decode.rs:29,54` | `chunk.try_into().unwrap()`——来自 `chunks_exact(8)`，数组大小静态保证，unwrap 不可触发。仅整洁性。 |

---

## ⚪ 级（死代码）

| ID | 位置 | 说明 |
|---|---|---|
| ⚪-1 | `batch_decode.rs` `decode_batch_i64`/`decode_batch_f64` + `simd.rs` | SIMD 批量解码整条路径**零生产调用方**（仅 mod.rs re-export + 测试）。 |
| ⚪-2 | `encoding.rs:27` `compare_encoded` | pub re-export 但无非测试外部调用方（仅内部 eval_filter_binary + 测试）。 |
| ⚪-3 | `types.rs:130` `VarLenBuffer::from_raw` | 零生产调用方（🟠-2 的潜在攻击面根源）。 |

---

## 系统性观察

1. **"修了一半"模式再现**（🟠-1）：skip_value 的 String 分支修了 BUG-6（加长度校验），Bool/Numeric 分支遗漏。与 16-bitcask_backend 的 fast_scan.rs:51 加守卫但 :164 遗漏、18-pax_backend 的 unreachable! 依赖脆弱标志同类——**安全修复覆盖不全**是仓库级模式。见 [[code-quality-audit-20260803]]。

2. **不变量信任 vs 校验**：VarLenBuffer（🟠-2）、I4 len（🟠-3）、debug_assert 守卫（🟡-2）都依赖**运行时维护的不变量**而非**反序列化时的校验**。对来自磁盘的数据，这是危险假设。

3. **SIMD 批量解码是死代码**（⚪-1）：整条性能优化路径未在生产中使用。

---

## 优先级矩阵

| 优先级 | ID | 问题 | 修复成本 |
|---|---|---|---|
| P1 应修 | 🟠-1 | skip_value Bool/Numeric 不校验长度 → OOB panic | 极低（2 行守卫） |
| P2 可修 | 🟠-2 | VarLenBuffer 无偏移校验 | 中（加 from_raw/Deserialize 校验） |
| P2 可修 | 🟠-3 | I4 len() off-by-one | 低 |
| P3 宜修 | 🟡-1~5 | checked_add / debug_assert / 截断 | 各自低 |
| 清理 | ⚪-1~3 | 删死 SIMD 路径 | 低 |

---

## 反证尝试记录

- 🟠-1：3 条反证全失败。`?` 不拦截 Some(2)；畸形磁盘数据可达；fast_scan 用 skip 不用 decode。
- 🟠-2：2 条反证均指向"from_raw 当前不活"而非"安全"。
- 🟠-3：2 条反证均指向"ColumnBlock 屏蔽"而非"TypedColumn 自身正确"。

---

## 验证门

- [x] 全部 🟠 的 file:line 已亲自 Read 核验（decoding.rs:186-188、types.rs:89-94/371/408）
- [x] skip_value vs decode_value 对比已读源码确认（decode 有守卫，skip 无）
- [x] 反证表无空行
- [x] AVX2 unsafe 健全性已确认

---

## 2026-08-05 复核（基线 `14e094de` → HEAD `c56ab59f`）

| ID | 原定级 | 复核状态 | 证据（当前 file:line） |
|----|--------|----------|------------------------|
| 🟠-1 | 🟠 | **已修复** | `decoding.rs:189-201`：0x01 分支 `bytes.len() >= 2`；0x02..0x04 分支 `bytes.len() >= 9`，不足返回 None |
| 🟠-2 | 🟠 | **已修复** | `types.rs:152-163` `from_raw` 校验非空/首0/单调/≤bytes.len()；手写 `Deserialize` 委托 `from_raw`（:46-60） |
| 🟠-3 | 🟠 | **已修复** | `types.rs:350-375` `I4Buffer` 加 `len: usize` 字段，`len()` 返回 `self.len` 非 `buf.len()*2` |

**结论**：本报告全部 🟠 已修复。修复提交 `3e21add0` / `97a33fc7` / `b78f59c7`。
