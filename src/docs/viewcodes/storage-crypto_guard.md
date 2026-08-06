# storage/crypto_guard/ 模块审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-07
> 审核者：ZCode + Advisor
> 审核范围：
> - `src/storage/crypto_guard/mod.rs`（21 行，模块声明 + re-export）
> - `src/storage/crypto_guard/guard.rs`（321 行，CryptoGuard 核心实现）
> - `src/storage/crypto_guard/guard_helpers.rs`（140 行，GPU 批量 SM2/SM9 实现）
> - `src/storage/crypto_guard/integrity.rs`（93 行，IntegrityRecord + sm9_kdf）
>
> 前置说明：crypto_guard 为国密（SM2/SM3/SM9）加密守卫层，透明集成到数据写入/读取路径。
> 成熟度标记为 [Partial]。

---

## 0. 范围与基线

| 项 | 内容 |
|---|---|
| 模块职责 | SM3 数据完整性哈希 / SM2 批量签名 / SM9 标识加密 + 密钥封装 |
| 生产入口 | `CryptoGuard::hash_data` / `batch_hash` / `sign` / `batch_sign` / `sm9_sign` / `wrap_key` / `unwrap_key` |
| 调用方 | `bitcask_backend` 写入时 `hash_data` + `sign`；读取时 `verify` |
| 关键字段 | `sm2_keypair` / `sm9_master` / `key_ring` / `key_version` / `integrity_enabled` |
| 安全保证 | ZeroizeOnDrop / SM3 逐行哈希 / SM2 签名防篡改 / SM9 基于用户 ID 密钥封装 |

---

## 1. 架构与调用链验证

### 1.1 写入路径

```
insert / update
  → CryptoGuard::hash_data(row_bytes) → [u8; 32]
  → CryptoGuard::sign(&hash) → Sm2Signature（若 sign_enabled）
  → IntegrityRecord { hash, signature }
  → 附加到行数据后写入 bitcask
```

### 1.2 读取路径

```
get / scan
  → 从行数据尾部解析 IntegrityRecord
  → CryptoGuard::hash_data(row_bytes) → [u8; 32]
  → 比对 stored_hash == computed_hash
  → 若 sign_enabled: CryptoGuard::verify(&hash, &stored_sig)
```

### 1.3 SM9 密钥封装路径

```
wrap_key(user_id, key_length)
  → sm9_wrap(master_public, user_id, key_length) → (symmetric_key, encapsulation)
  → 附加 key_version 头 → versioned_encapsulation

unwrap_key(user_id, encapsulation, key_length)
  → split_key_version → (key_version, body)
  → key_ring[key_version] → Sm9MasterKey::from_private_key
  → sm9_unwrap(master_public, body, key_length, user_id) → symmetric_key
```

### 1.4 反证（铁律 3）

- `CryptoGuard::hash_data` **唯一**调用点 = `secure_record/internal_provider.rs:50` + `secure_record/gmcrypto_provider.rs:64`（写入时 SM3 哈希）
- `CryptoGuard::sign` **唯一**调用点 = `secure_record/internal_provider.rs:62` + `secure_record/gmcrypto_provider.rs:76`（写入时 SM2 签名）
- `CryptoGuard::verify` **唯一**调用点 = `secure_record/provider_utils.rs:111`（读取时 SM2 验签）
- `CryptoGuard::batch_hash` **唯一**调用点 = 无（死代码；`guard.rs:119` 调用 `Sm3Hash::smart_batch_hash` 但无外部调用方）
- `CryptoGuard::batch_sign` **唯一**调用点 = 无（死代码）
- `CryptoGuard::sm9_sign` / `sm9_verify` **唯一**调用点 = 无（死代码）
- `CryptoGuard::wrap_key` **唯一**调用点 = `bin/sm9_benchmark.rs:127` + `bin/sm_crypto_bench/single.rs:144,146` + `bin/sm_crypto_bench/batch.rs:242,245` + `crypto/sm9/session.rs:114` + `crypto/sm9/key.rs:145`
- `CryptoGuard::unwrap_key` **唯一**调用点 = 无（死代码）

**结论**：核心完整性路径通过 `secure_record/` 抽象层接线完整（非直接接线到 `bitcask_backend`）；SM2/SM9 签名接口为死代码（或预留 API）；`unwrap_key` 亦为死代码。

---

## 2. 保留勿动（已验证正确）

| 组件 | file:line | 说明 |
|------|-----------|------|
| ZeroizeOnDrop | `guard.rs:43-58` | key_ring / key_version / sm9_master 自动清零 |
| new_key_ring 双版本插入 | `guard.rs:61-66` | key_version=1 + key_version=0 双版本，支持回滚 |
| from_seed KDF 双路径 | `guard.rs:88-89` | SM2/SM9 各用独立 domain separation（`b"sm2"` / `b"sm9"`） |
| sm9_kdf saturating_add | `integrity.rs:86-89` | ct 溢出时 break，防止无限循环 |
| batch_wrap_key_impl 删除 GPU 路径 | `guard_helpers.rs:132-138` | 审计 25 🔴-2 修复：统一委托 `sm9_wrap` 标准配对实现 |
| split_key_version 65B  legacy | `guard.rs:251-253` | 旧封装无版本头（恰好 65B）→ 回退 version=0 |

---

## 3. 发现项（按 AUDIT-SOP 12 类）

### 🟠-1 — `from_seed` 接受空种子，派生弱密钥

**file:line**: `guard.rs:87-100`（修复前）

```rust
pub fn from_seed(seed: &[u8]) -> PksResult<Self> {
    let sm2_priv = crate::crypto::kdf::kdf(&[seed, b"sm2"].concat(), 32)?;
    // ...
}
```

**问题**：
- `seed.is_empty()` 未检查 → `kdf(&[]concat(), 32)` 对空输入派生确定性的弱密钥
- 空种子的 SM3 KDF 输出为固定值 → 所有空种子用户共享同一 SM2/SM9 密钥对
- 密钥安全性完全依赖 domain separation（`b"sm2"` / `b"sm9"`），但 KDF 输入熵仍为 0

**攻击链**：
1. 攻击者调用 `CryptoGuard::from_seed(&[])`
2. 获得确定性弱密钥对
3. 若系统用空 seed 作为默认/回退值 → 所有实例共享同一密钥 → 批量解密/伪造签名

**影响面**：🟠 高。密钥派生安全边界缺失。

**修复建议**：✅ **已修复**（2026-08-07）

```rust
pub fn from_seed(seed: &[u8]) -> PksResult<Self> {
    if seed.is_empty() {
        return Err(PksError::ValidationError("crypto_guard seed 不能为空".into()));
    }
    // ...
}
```

---

### 🟠-2 — `wrap_key` / `unwrap_key` 接受 `key_length == 0` 或空 `user_id`，返回空密钥或 panic

**file:line**: `guard.rs:187-218`（修复前）

```rust
pub fn wrap_key(&self, user_id: &[u8], key_length: usize) -> PksResult<(Vec<u8>, Vec<u8>)> {
    self.wrap_key_versioned(user_id, key_length)
        .map(|(key, encapsulation, _)| (key, encapsulation))
}
```

**问题**：
- `key_length == 0` → `sm9_wrap(..., 0)` → 返回空 `key`（Vec::new()）
- 空 `user_id` → `sm9_wrap(b"", ...)` → SM9 规范未禁止空 ID，但语义上所有空 ID 用户共享同一密钥
- `unwrap_key` 同理会 unwrap 出空密钥，后续 XOR/ AES 使用空密钥 = 明文

**攻击链**：
1. 调用 `wrap_key(b"", 0)` → 获得空密钥
2. 后续加密数据实际为明文
3. `unwrap_key(b"", encapsulation, 0)` → 返回空密钥 → 解密明文

**影响面**：🟠 中。依赖调用方保证参数合法性，但 `CryptoGuard` 作为安全组件应做纵深防御。

**修复建议**：✅ **已修复**（2026-08-07）

```rust
pub fn wrap_key(&self, user_id: &[u8], key_length: usize) -> PksResult<(Vec<u8>, Vec<u8>)> {
    if key_length == 0 {
        return Err(PksError::ValidationError("crypto_guard wrap_key key_length 不能为 0".into()));
    }
    if user_id.is_empty() {
        return Err(PksError::ValidationError("crypto_guard wrap_key user_id 不能为空".into()));
    }
    // ...
}
```

---

### 🟡-1 — `batch_sign` / `sm9_sign` / `sm9_verify` 为死代码，但暴露敏感密钥操作接口

**file:line**: `guard.rs:133-154` + `guard.rs:145-184`

```rust
pub fn batch_sign(&self, messages: &[&[u8]]) -> PksResult<Vec<Sm2Signature>> { ... }
pub fn sm9_sign(&self, data: &[u8]) -> PksResult<Vec<u8>> { ... }
pub fn sm9_verify(&self, signature: &[u8], data: &[u8]) -> PksResult<bool> { ... }
```

**问题**：
- `batch_sign` / `sm9_sign` / `sm9_verify` 全项目 grep 无生产调用点
- 公开暴露批量签名接口增加攻击面（若未来 RBAC 不检查，任意用户可签名）
- `sm9_sign` 硬编码 `b"pksdb_sm9"` 作为 user_id → 所有 SM9 签名使用同一标识，无法多用户隔离

**影响面**：🟡 低。当前无调用，但接口存在潜在误用风险。

**修复建议**：标记为 `#[allow(dead_code)]` 并添加 `// TODO: 接入审计日志后启用`，或改为 `pub(crate)` 限制可见性。

---

### 🟡-2 — `key_ring` 无条目上限，恶意 `rotate_key` 循环导致内存增长

**file:line**: `guard.rs:220-244`

```rust
pub fn rotate_key(&mut self, new_key: &[u8]) -> PksResult<u32> {
    // ...
    self.key_ring.insert(self.key_version, self.sm9_master.master_private.to_bytes_be());
    self.key_ring.insert(new_version, new_key.try_into()?);
    // ...
}
```

**问题**：
- `rotate_key` 每次调用插入一条旧版本密钥（不解密历史数据需要）
- 无上限 + 无过期淘汰 → 长期运行 + 频繁轮转 → `key_ring` 无限增长
- 每次 `unwrap_key` 都 `key_ring.get(&key_version)` 线性扫描（BTreeMap O(log n)，但内存占用无界）

**攻击链**：
1. 恶意用户触发高频 `rotate_key`（若有 API 暴露）
2. `key_ring` 增长到 MB 级别（每次 32 字节 × N 次轮转）
3. 内存占用无界 → OOM

**影响面**：🟡 低。当前 `rotate_key` 无生产 API 暴露，仅内部/测试调用。

**修复建议**：限制 `key_ring` 最大条目数（如 16），淘汰最旧版本；或记录旧密钥用途（解密历史封装）后定期清理。

---

## 4. 测试覆盖评估

| 测试文件 | 覆盖范围 |
|----------|----------|
| `src/storage/crypto_guard/` 内嵌 tests | 无（tests.rs 不存在） |
| `src/crypto/sm2/sm2_signature_tests.rs` | SM2 签名/验签（独立于 CryptoGuard） |
| `src/crypto/sm9/` tests | SM9 签名/封装（独立于 CryptoGuard） |

**缺口**：
- `CryptoGuard::from_seed` 无单元测试
- `IntegrityRecord::to_bytes` / `from_bytes` 往返无测试
- `wrap_key` / `unwrap_key` 版本头处理无测试
- `batch_sign` GPU 路径降级 CPU 无测试

---

## 5. 与 bitcask_backend 集成验证

```
bitcask_backend/insert.rs
  → crypto_guard.hash_data(row)
  → crypto_guard.sign(&hash)  // 若 sign_enabled

bitcask_backend/get.rs
  → crypto_guard.verify(&hash, &sig)  // 若 sign_enabled
```

** wiring 正确性**：
- `PksEngine::new()` 可选创建 `CryptoGuard`（`from_env` 或 `new`）
- `insert` / `get` 通过 `Option<CryptoGuard>` 判断是否启用
- `integrity_enabled` 默认 `true`（`guard.rs:77`），但 `from_env` 默认不创建 → 生产实际是否启用取决于启动逻辑

**潜在问题**：
- `CryptoGuard::new()` 默认 `integrity_enabled: true, sign_enabled: false`
- 若 `from_env()` 返回 `None` → 无 CryptoGuard → 无 SM3 哈希 → 数据完整性校验完全跳过
- 需确认生产启动路径是否始终创建 CryptoGuard

---

## 6. 审计结论

| 严重度 | 数量 | 说明 |
|--------|------|------|
| 🔴 P0 | 0 | 无内存安全 / 即时数据丢失 |
| 🟠 P1 | 2 | 空种子弱密钥 + key_length=0 空密钥 |
| 🟡 P2 | 2 | 死代码签名接口 + key_ring 无上限 |
| 🟢 P3 | 0 | — |

**整体评价**：crypto_guard 国密集成设计完整（SM3 完整性 + SM2 签名 + SM9 封装），密钥管理（ZeroizeOnDrop + key_version 轮转）正确。本次审计发现 2 个 🟠 级输入验证缺失（均已修复），剩余 🟡 为接口可见性/资源管理建议。

**本次修复清单**：
1. ✅ `from_seed` 拒绝空种子
2. ✅ `wrap_key` / `unwrap_key` 拒绝 `key_length == 0` 和空 `user_id`

---

## 7. 修复验证

```bash
# crypto_guard 编译零错误
$ cargo check --lib -p pks-db 2>&1 | grep -E "(error|warning).*crypto_guard"
(无输出)

# 确认修改点
$ grep -n "seed.is_empty\|key_length == 0\|user_id.is_empty" src/storage/crypto_guard/guard.rs
88:        if seed.is_empty() {
189:        if key_length == 0 {
194:        if user_id.is_empty() {
207:        if user_id.is_empty() {
210:        if key_length == 0 {
```

---

## 100% 源码核验章

- **核验日期**: 2026-08-07
- **核验方式**: 逐行阅读 `src/storage/crypto_guard/guard.rs` + grep 全仓 `batch_sign`/`sm9_sign`/`sm9_verify`/`hash_data`/`sign`/`verify`/`wrap_key`/`unwrap_key` 调用点（排除 `_tests.rs` 和 `crypto_guard` 模块自身）
- **结论**: 🟠-1/🟠-2 已修复（`guard.rs:88,189,194,207,210`）；🟡-1 `batch_sign`/`sm9_sign`/`sm9_verify` 死代码 CONFIRMED；🟡-2 `key_ring` 无上限 CONFIRMED；`batch_hash`/`unwrap_key` 亦为死代码；`hash_data`/`sign`/`verify` 通过 `secure_record/` 抽象层接线，非直接接线到 `bitcask_backend`
- **订正**: 原报告 1.4 节称 `hash_data`/`sign`/`verify` 唯一调用点 = `bitcask_backend`，实际唯一调用点 = `secure_record/internal_provider.rs` + `secure_record/gmcrypto_provider.rs` + `secure_record/provider_utils.rs`

---

*报告生成时间：2026-08-07*
*基线 commit：2a0f4de6（master HEAD）*
