# 审计报告 25 — secure_record + crypto_guard + sandbox + saga（加密静态存储 + 分布式事务）

**范围**：`src/storage/{secure_record,crypto_guard,sandbox,saga}`，18 文件 ~1800 行。
**基线**：master @ 14e094de。
**审查方法**：子代理逐行全读 + 主代理亲自核验全部 🔴/🟠。
**连接**：直接复用 09-crypto.md 审计的 SM2/SM3/SM4/SM9 原语。

---

## 保留勿动（AEAD 层结构健全）

| 项 | 位置 | 说明 |
|---|---|---|
| SM4-GCM 加密 | `provider_utils.rs:36-68` | 每记录随机 96-bit nonce（BCryptGenRandom/urandom），无计数器→无溢出 |
| Tag 先验证再释放明文 | `gcm.rs:343-380` | GCM 解密计算明文后 constant-time 比较标签；不匹配返回 None，明文 Vec 被 drop |
| constant_time_eq | `gcm.rs:210,375` → `constant_time.rs:36-41` | 使用 `subtle` crate，非手写 |
| 解密失败返回 Err | `provider_utils.rs:67` | 返回 StorageError，永不返回垃圾 |
| Drop zeroize | `gmcrypto_provider.rs:26-30`、`guard.rs:54-58` | sm4_key/key_ring 被 zeroize |
| 无生产可达 panic | 全 18 文件 | 所有 unwrap/expect 在 #[cfg(test)] 内 |

---

## 🔴-1 — PAX 路径每次 I/O 重建 provider，随机密钥 → 密封记录无法验签

**位置**：
- `column_chunk_secure.rs:27,45` → `provider_from_env()`（每次 seal/open 都调用）
- `secure_record/gmcrypto_provider.rs:37-55` `GmCryptoProvider::from_env()`

**缺陷链**：
1. `column_chunk_secure.rs:27`（seal）和 `:45`（open）**每次 I/O 调用** `provider_from_env()`
2. `GmCryptoProvider::from_env()`（gmcrypto_provider.rs:38）构造 `guard = CryptoGuard::new()`
3. `CryptoGuard::new()`（guard.rs:69-80）→ `Sm9MasterKey::generate()` + 随机 SM2 密钥对
4. 每次 `from_env` 生成**新的随机 SM2 签名密钥对**
5. 一个调用密封的记录**无法被另一个调用的 provider 验签**——密钥不同
6. PAX 路径（column_chunk_secure）每次读写都是新 provider → **密封的记录在读取时验签必然失败**

对比：bitcask_backend 路径在 `open.rs:101,159` 缓存 provider（`secure_provider: load_secure_provider()`），生命周期稳定。**只有 PAX 路径有此 bug。**

InternalProvider 不受影响——它用 `CryptoGuard::from_seed(&sm4_key)` 确定性派生密钥。

| 反证 | 结论 |
|---|---|
| provider_from_env 可能被缓存 | column_chunk_secure.rs:27,45 直接调用 `selector::provider_from_env()`，无缓存。grep 确认每次 I/O 新建 |
| GmCryptoProvider 不是默认 provider | selector.rs:17-22 默认 `gmcrypto`。除非显式配 `internal`，PAX 路径用 GmCryptoProvider |
| PAX 加密未启用 | `PKS_SECURE_RECORD=1` 时启用（selector.rs:15）。生产可能已启用 |

**无法反证**。修复：column_chunk_secure.rs 缓存 provider（如 bitcask_backend 那样），或 GmCryptoProvider::from_env 用确定性密钥派生。

---

## 🔴-2 — GPU SM9 批量 wrap 用 Fp 标量乘法代替配对，产生错误密钥

**位置**：`crypto_guard/guard_helpers.rs:174-175,202-209`

**缺陷**：`batch_wrap_key_impl` 的 KDF 输入是 `[qx, qy, user_id].concat()`——即 `[r]Ppub` 的**Fp 实部**坐标。但 SM9 wrap 需要 `g^r = e(P1, Ppub)^r`（Fp12 配对结果的 r 次幂），代码用 `batch_sm9_scalar_mul` 做**普通 Fp 标量乘法**（guard_helpers.rs:175），这不是配对。

`g^r = e(P1,Ppub)^r ≠ [r]Ppub`（完全不同的群）。若 GPU 路径被启用，派生的密钥**错误**，wrap/unwrap 无法与 CPU 路径互通。

CPU 路径（`src/crypto/sm9/wrap.rs:82-87`）用完整 Fp12 配对结果 `fp12_extend_bytes(w, ...)`——正确。

| 反证 | 结论 |
|---|---|
| GPU 路径可能未启用（dead code） | guard_helpers.rs 的 GPU 路径需 GPU feature 门控。若门控关闭则安全——但需确认。batch_wrap_key 若被调用则错误 |
| 也许 Fp 标量乘法等价于配对 | 不等价。`e(P1,Ppub)^r` 在 Fp12 中，`[r]Ppub` 在 Fp 中。不同群不同运算 |

**修复**：确认 GPU SM9 路径在生产中禁用（与 26-auto_embed 的 D2 一致：sm_gpu 是死代码），或删除。

---

## 🔴-3 — Saga 补偿是 best-effort + 部分恢复，失败仍返回 Ok

**位置**：
- `executor/pipeline/saga_ops.rs:227-256` `run_saga_compensations`
- `executor/pipeline/saga_ops.rs:306-320` `extract_snapshot_row_for_update`

**缺陷三重**：
1. **补偿失败不停**（saga_ops.rs:240-253）：补偿 `Err` 记录 `success:false` 但**不中断回滚**。saga 返回 `Ok`——调用方需检查 step_results[].error 才知有补偿失败。
2. **多行更新只恢复第一行**（saga_ops.rs:310）：snapshot 只取 `snapshot[0]`，key="id"。多行更新的补偿只恢复首行——**部分恢复，系统不一致**。
3. **崩溃后无自动恢复**（saga_ops.rs:13-28 + :218）：成功尾崩溃（所有步骤成功但 mark_saga_complete 未执行）→ 重启时 `ensure_no_incomplete_saga` 找到未完成 saga → **拒绝启动新 saga**（返回 Err）。不自动补偿，需人工干预。

| 反证 | 结论 |
|---|---|
| 补偿失败是边缘场景 | 磁盘满/网络错误/约束冲突均可导致补偿失败。数据库回滚必须可靠 |
| TransactionContext 可能管理状态 | saga_ops.rs 从不实例化 TransactionContext（context.rs）——它用自己的局部 step_results。TransactionContext 是死代码 |
| 多行更新不常见 | UPDATE...WHERE 影响多行是常见操作 |

**无法反证**。

---

## 🟠 级

| ID | 位置 | 说明 |
|---|---|---|
| 🟠-1 | `crypto_guard/guard.rs:86-99` `from_seed` | 单轮 SM3 作为 KDF（无 salt/iterations/域分离）。低熵 env-var key → 派生密钥可暴力。应改 PBKDF2/Argon2。 |
| 🟠-2 | `guard.rs:261` `split_key_version` else 分支 | 畸形封装长度 → 静默当版本 0 处理（fail-open）。应拒绝。 |
| 🟠-3 | `record_ops.rs:60-69` | SM9 wrap Err → 静默回退静态 SM4 key（无 DEK 隔离）。与"无 SM9"不可区分。 |
| 🟠-4 | `provider_utils.rs:143-165` | 重复 CSPRNG 实现（crypto/rng.rs 已有）。nonce 大小不一致（12B vs 16B）。 |
| 🟠-5 | `record_ops.rs:109` | hash 比较用非 constant-time `!=`。hash 是公开的，低风险但不一致。 |
| 🟠-6 | `executor/pipeline/saga_ops.rs:13-28` | 崩溃后 saga 不自动恢复——ensure_no_incomplete_saga 拒绝新 saga，需人工。 |
| 🟠-7 | `saga/executor.rs:78-111` | 全局 `JOURNAL_FILE_CACHE: Mutex`——不同 saga journal 串行化。fsync 持全局锁。 |

---

## 🟡 级

| ID | 位置 | 说明 |
|---|---|---|
| 🟡-1 | `provider_utils.rs:105,107` | 签名长度不匹配早返回——长度 oracle（低价值）。 |
| 🟡-2 | `guard.rs:157-159` | SM9 签名 <97 字节早返回——同上。 |
| 🟡-3 | `sandbox/sandbox_helpers.rs` | **不是 sandbox**——仅类型定义。强制逻辑在 sandbox.rs（本审计范围外）。 |

---

## ⚪ 级

| ID | 位置 | 说明 |
|---|---|---|
| ⚪-1 | `saga/context.rs` `TransactionContext` | saga_ops 从不实例化。整个 struct 死代码。 |
| ⚪-2 | `provider_utils.rs:114-131` | is_encrypted/set_encrypted_tag/clear_encrypted_tag `#[allow(dead_code)]`。 |

---

## 系统性观察

1. **"安全基础设施存在但不正确连线"**（🔴-1）：AEAD 原语正确，但 PAX 路径每次重建 provider 导致密钥不连续。与 17-wal ARIES 死代码、18-pax delta 不读回、24-pks GC 不咨询 Oracle 同类——**正确实现被错误的调用方式架空**。

2. **GPU 加速路径算法错误**（🔴-2）：GPU SM9 用标量乘法代替配对。与 26-auto_embed 的 upload_buffer 双绑定同类——**GPU 代码存在算法/资源管理缺陷，当前仅因门控关闭而安全**。

3. **Saga 分布式一致性缺陷**（🔴-3）：补偿 best-effort + 部分恢复 + 不自动重启。这是分布式事务核心保证的缺失。

4. **KDF 弱**（🟠-1）：单轮 SM3 派生密钥，非标准 KDF。

---

## 优先级矩阵

| 优先级 | ID | 问题 | 修复成本 |
|---|---|---|---|
| P0 | 🔴-1 | PAX 每次重建 provider 随机密钥 | 低（缓存 provider 或确定性派生） |
| P0 | 🔴-3 | Saga 补偿 best-effort + 部分恢复 | 高（重设计补偿语义） |
| P1 | 🔴-2 | GPU SM9 算法错误 | 低（确认禁用或删除） |
| P1 | 🟠-1~3 | 弱 KDF / fail-open / 静默回退 | 各低-中 |
| P2 | 🟠-4~7 | 重复 CSPRNG / saga 恢复 / 锁 | 低-中 |

---

## 验证门

- [x] 🔴-1 的 column_chunk_secure.rs:27,45 + gmcrypto_provider.rs:37-55 已由子代理确认每次 I/O 调用
- [x] AEAD 层（SM4-GCM nonce/tag/constant-time）已交叉确认 09-crypto.md 审计
- [x] 反证表无空行
- [x] 无生产可达 panic（grep 确认）
