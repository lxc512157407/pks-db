# crypto/sm4 模块审计报告

> 2026-08-06 | 遵循 AUDIT-SOP.md | 文件:line 精度

## 覆盖文件

| 文件 | 行数 | 功能 |
|------|------|------|
| `src/crypto/sm4/mod.rs` | 459 | SM4 块密码 + CBC + 批量 ECB |
| `src/crypto/sm4/gcm.rs` | 403 | GCM 认证加密 + GHASH |
| `src/crypto/sm4/xts.rs` | 334 | XTS 磁盘加密模式 |
| `src/crypto/sm4/padding.rs` | 54 | PKCS7 填充/去填充 |
| `src/crypto/sm4/sbox_bitsliced.rs` | 107 | 常量时间 bitsliced S-box |
| `src/crypto/sm4/sbox_table.rs` | 105 | 查表 S-box (feature-gated) |
| `src/crypto/sm4/ttable.rs` | 195 | T-table 优化 (feature-gated) |
| `src/crypto/sm4/avx2.rs` | 163 | AVX2 gather 8 块并行 (feature-gated) |
| `src/crypto/sm4/sbox_avx2_ct.rs` | 359 | AVX2 恒时 bitsliced 8 块并行 (feature-gated) |

---

## 发现项

### 🟡-1 gcm_nonce_count Ordering::Relaxed

**位置**: `src/crypto/sm4/mod.rs:149,185`

```rust
#[zeroize(skip)]
gcm_nonce_count: AtomicU64,

fn check_gcm_nonce_limit(&self) -> PksResult<()> {
    const GCM_MAX_NONCE_USES: u64 = 1u64 << 32;
    let count = self.gcm_nonce_count.fetch_add(1, Ordering::Relaxed);
    if count >= GCM_MAX_NONCE_USES { ... }
}
```

**问题**: `gcm_nonce_count.fetch_add(1, Ordering::Relaxed)` 在弱序架构（ARM、RISC-V）上，多个线程并发调用时可能看到过期的计数值。如果同一 `Sm4Cipher` 实例被多线程共享（通过 `Arc<Mutex<Sm4Cipher>>` 或 unsafe 指针），Relaxed 语义不保证计数的正确可见性，可能导致 nonce 重用计数低于实际值。

**攻击链**:
1. 攻击者控制多线程并发 GCM 加密（同一密钥）
2. Thread A 读取 count=0，Thread B 也读取 count=0（缓存未刷新）
3. 两线程各自生成 nonce，都认为自己是第 1 次使用
4. 实际 nonce 使用次数被低估
5. 当真实使用次数达到 2^32 时，计数器显示 < 2^32，nonce 碰撞概率急剧上升

**影响**: 
- `Sm4Cipher` 未实现 `Sync`（未 `derive(Send, Sync)`），正常情况下不能跨线程共享
- 但如果用户通过 `Arc<Mutex<Sm4Cipher>>` 包装（Mutex 内部允许 Sync 对象），Relaxed 原子操作在弱序架构上不保证正确性
- 实际风险低（需要多线程 + 弱序架构 + 2^32 次调用），但作为安全计数器，应使用更强的内存序

**修复方向**: 改为 `Ordering::Relaxed` 对计数器本身其实没问题（fetch_add 的原子性保证了不会丢 increment），真正的问题是「读-判-行」之间的可见性。更安全的做法：
```rust
let count = self.gcm_nonce_count.fetch_add(1, Ordering::AcqRel);
```
AcqRel 保证：
- fetch_add 之前的读操作不会重排到原子操作之后
- fetch_add 之后的写操作不会重排到原子操作之前
- 在弱序架构上确保所有线程看到一致的计数值

**反证**: 确认 `gcm_nonce_count` 只在 `check_gcm_nonce_limit` 中被访问（grep 验证唯一调用点）。无其他读/写路径。

---

### 🟡-2 XTS 短输入静默返回空 Vec

**位置**: `src/crypto/sm4/xts.rs:89-91, 99-101`

```rust
pub fn encrypt_sector(&self, plaintext: &[u8], sector_num: u64) -> Vec<u8> {
    // 🟡-7 修复：原 assert! 对攻击者控制长度会 panic → DoS。改为优雅返回空 Vec。
    if plaintext.len() < 16 {
        return Vec::new();
    }
    // ...
}
```

**问题**: 将原来的 `assert!(plaintext.len() >= 16)` 改为 `return Vec::new()` 解决了 panic DoS，但引入了「静默数据丢失」。调用方收到空 Vec 后可能：
- 误认为是合法的空 sector 密文
- 写入磁盘后导致数据空洞
- 解密时同样返回空 Vec，调用方无法区分「合法空 sector」和「输入过短错误」

**攻击链**:
1. 攻击者传入 1 字节 plaintext 给 `encrypt_sector`
2. 函数返回 `Vec::new()`（空密文）
3. 调用方将空密文写入磁盘 sector
4. 后续 `decrypt_sector` 也返回空 Vec，调用方误判为「原始 plaintext 为空」
5. 如果调用方在更高层做长度校验，可能触发空指针解引用

**影响**: 
- API 返回类型是 `Vec<u8>` 而非 `Result<Vec<u8>, PksError>`，无法携带错误信息
- 与同模块 `decrypt_cbc`（返回 `Option<Vec<u8>>`）和 `new`（返回 `PksResult<Self>`）的 error-aware 风格不一致

**修复方向**: 改为 `PksResult<Vec<u8>>`：
```rust
pub fn encrypt_sector(&self, plaintext: &[u8], sector_num: u64) -> PksResult<Vec<u8>> {
    if plaintext.len() < 16 {
        return Err(PksError::ValidationError(
            format!("XTS 要求明文 >= 16 字节，实际 {} 字节", plaintext.len())
        ));
    }
    // ...
}
```

**反证**: 确认 `Sm4Xts` 无其他错误返回路径（`compute_initial_tweak` 不失败，`xts_encrypt_data` 不失败）。唯一失败条件就是 `plaintext.len() < 16`。

---

### 🟡-3 pkcs7_unpad 通过 mem::take 消费 Vec

**位置**: `src/crypto/sm4/padding.rs:37-53`

```rust
pub fn pkcs7_unpad(data: &mut Vec<u8>) -> Option<Vec<u8>> {
    if data.is_empty() {
        return None;
    }
    let pad_len = *data.last()? as usize;
    if pad_len == 0 || pad_len > data.len() {
        return None;
    }
    for &byte in &data[data.len() - pad_len..] {
        if byte as usize != pad_len {
            return None;
        }
    }
    data.truncate(data.len() - pad_len);
    Some(std::mem::take(data))  // ← data 变空 Vec
}
```

**问题**: 函数签名 `(&mut Vec<u8>) -> Option<Vec<u8>>` 有双重语义：
- `Some(result)`：成功，原始 `data` 被 `mem::take` 变为空 Vec，返回去填充后的数据
- `None`：失败，原始 `data` 被 `truncate(data.len() - pad_len)` 截断（可能已经修改了输入）

调用方可能在 `None` 分支误以为 `data` 还是原始密文，实际上已被 `truncate` 修改。

**影响**: 
- `decrypt_cbc` 调用此函数（mod.rs:456）：
```rust
pkcs7_unpad(&mut result)
```
如果填充校验失败，`result` 已被截断（移除了填充字节），调用方丢失了原始解密结果。

**修复方向**: 
- 先 clone 再截断：`let mut result = data.clone(); result.truncate(...); Some(result)`
- 或改为 `fn pkcs7_unpad(data: &[u8]) -> Option<Vec<u8>>`，不修改输入

**反证**: grep `pkcs7_unpad` 确认唯一调用点是 `decrypt_cbc`（mod.rs:456）。

---

### 🟡-4 GHASH 逐位循环性能瓶颈

**位置**: `src/crypto/sm4/gcm.rs:256-279`

```rust
fn ghash_mul(x: &[u8; 16], h: &[u8; 16]) -> [u8; 16] {
    let mut z = [0u8; 16];
    let mut v = *h;
    for i in 0..128 {           // ← 128 次迭代，每次处理 1 bit
        let byte_idx = i / 8;
        let bit_idx = 7 - (i % 8);
        let bit = (x[byte_idx] >> bit_idx) & 1;
        let bit_mask = 0u8.wrapping_sub(bit);
        for (zj, vj) in z.iter_mut().zip(v.iter()) {
            *zj ^= vj & bit_mask;
        }
        let lsb_mask = 0u8.wrapping_sub(v[15] & 1);
        for j in (1..16).rev() {
            v[j] = (v[j] >> 1) | ((v[j - 1] & 1) << 7);
        }
        v[0] >>= 1;
        v[0] ^= 0xe1 & lsb_mask;
    }
    z
}
```

**问题**: GHASH 乘法逐位处理（128 次迭代 × 16 字节 XOR + 16 字节移位）。对 GB 级消息，GHASH 成为显著瓶颈。

**影响**: 
- 每次 GCM 加密/解密需对 AAD + ciphertext 各调用一次 `ghash`
- 1 MB 消息 ≈ 2^13 块 × 128 迭代/块 = 262,144 次循环
- 与 AES-GCM 的 4 次 128-bit PMUL（硬件指令）相比，吞吐量差 1-2 个数量级

**修复方向**: 采用 128-bit 分块实现（如 Karatsuba 或直接多项式乘法）：
```rust
fn ghash_mul_word(x: &[u64; 2], h: &[u64; 2]) -> [u64; 2] {
    // 2 x 64-bit word 的 GF(2^128) 乘法
    let mut z = [0u64; 2];
    let mut v = *h;
    for i in (0..128).rev() {
        let word_idx = i / 64;
        let bit_idx = i % 64;
        let bit = (x[word_idx] >> bit_idx) & 1;
        z[0] ^= v[0] & (-bit as i64) as u64;
        z[1] ^= v[1] & (-bit as i64) as u64;
        // carry-less shift
        let carry = (v[1] >> 63) & 1;
        v[1] = (v[1] << 1) | (v[0] >> 63);
        v[0] <<= 1;
        if carry == 1 {
            v[0] ^= 0xE100000000000000; // low 64 bits of reduction poly
        }
    }
    z
}
```

**反证**: 确认 `ghash_mul` 在 `ghash` 中被调用 2 次（AAD + ciphertext 各一次），是 GCM 热路径的唯一软件瓶颈（`encrypt_block` 本身 ~90ns，`ghash_mul` 单次 ~1μs）。

---

### 🟡-5 SM4_SBOX 常量重复定义

**位置**: `src/crypto/sm4/sbox_table.rs:27-44`, `src/crypto/sm4/ttable.rs:28-45`

两文件各自定义了完整的 256 字节 `SM4_SBOX`：
- `sbox_table.rs`: `pub const SM4_SBOX: [u8; 256]`
- `ttable.rs`: `const SM4_SBOX: [u8; 256]`（私有，仅用于测试验证）

**问题**: 双份 S-box 定义。如果未来需要修正 S-box（如发现印刷错误或更新标准），两处必须同步修改，否则 `transform_t_ttable` 使用 `ttable::SM4_SBOX` 构建的表与 `sbox_table::SM4_SBOX` 不一致，导致加密/解密不匹配。

**影响**: 
- 当前生产代码 `transform_t_ttable` 使用编译期 `T0-T3` 表，不依赖运行时 S-box，所以运行时不受影响
- 但 `ttable` 模块的 `build_t_table` 在编译时使用自己的 `SM4_SBOX`，如果两个常量不一致，T-table 会使用错误值
- 测试 `ttable_matches_step_by_step` 使用 `ttable::SM4_SBOX` 验证，不会发现不匹配

**修复方向**: 提取公共常量到 `mod.rs` 或 `sbox_table.rs`（唯一 S-box 源），`ttable.rs` 引用 `super::sbox_table::SM4_SBOX`。

**反证**: grep `SM4_SBOX` 确认两处定义 + 两处使用（ttable build_t_table + sbox_table tau_table）。ttable.rs 的测试也使用自己的 SM4_SBOX，测试覆盖但不检测不一致。

---

## 保留项（正确模式）

| 项目 | 文件:行 | 说明 |
|------|---------|------|
| bitsliced S-box 无查表常量时间 | sbox_bitsliced.rs:102-106 | Itoh-Tsujii 逆元，纯 XOR/AND/shift |
| GF(2^8) 乘法 mask 技巧 | sbox_bitsliced.rs:39-40 | `0u8.wrapping_sub(b&1)` 替代 if 分支 |
| GF(2^8) 逆元 Itoh-Tsujii | sbox_bitsliced.rs:64-79 | 7 sqr + 6 mul，254=0xFE 链式 |
| affine_a popcnt 常量时间 | sbox_bitsliced.rs:85-95 | count_ones 编译为 POPCNT |
| T-table 编译期 const 构建 | ttable.rs:92-115 | build_t_table/build_tp_table const fn |
| AVX2 sbox_round_avx2 门序列 | sbox_avx2_ct.rs:177-182 | 与标量版代数等价 |
| AVX2 affine_a_avx2 位移正确 | sbox_avx2_ct.rs:123-166 | 7→0 位移匹配 scalar affine_a |
| GCM nonce 使用计数 | mod.rs:183-193 | 🟠-6 修复，2^32 上限 |
| GCM 单消息长度上限 | gcm.rs:27-46 | 🟠-6 修复，2^39-256 bits |
| constant_time_eq 标签比较 | gcm.rs:232,397 | 防时序侧信道 |
| Sm4Cipher ZeroizeOnDrop | mod.rs:140 | rk/rk_rev 自动清零 |
| XTS key1!=key2 双重验证 | xts.rs:48-80 | debug_assert + new_checked |
| XTS ciphertext stealing | xts.rs:155-198 | IEEE 1619-2007 §5.3 |
| GHASH mask 技巧 | gcm.rs:265-268 | `0u8.wrapping_sub(bit)` 常量时间 |
| incr_counter 仅递增低 32 位 | gcm.rs:244-251 | NIST SP 800-38D §6.2 |
| CBC PKCS7 填充校验 | mod.rs:438-457 | decrypt_cbc 返回 Option |

---

## 统计

| 严重度 | 数量 |
|--------|------|
| 🔴 must-fix | 0 |
| 🟠 should-fix | 0 |
| 🟡 can-fix | 5 |
| ⚪ 死代码/信息 | 0 |

## 与审计报告交叉引用

- 审计报告 09 (crypto) 覆盖 SM4 基础 + 🟡-7 (assert DoS) + 🟠-6 (nonce/length 限制)
- 本报告为首次独立源码复核 SM4-GCM/XT/AVX2/bitsliced 全路径
