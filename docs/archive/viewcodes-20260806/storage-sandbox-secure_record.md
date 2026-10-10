# 审核报告：storage/sandbox + secure_record

- **审核日期**: 2026-08-07
- **审核范围**: `src/storage/sandbox.rs` + `src/storage/sandbox/sandbox_helpers.rs` + `src/storage/secure_record/{mod,codec,provider,provider_utils,record_ops,selector,types,gmcrypto_provider,internal_provider}.rs`
- **审核方法**: AUDIT-SOP grep 交叉验证 + 反证尝试

## 总览

| 等级 | 数量 | 说明 |
|------|------|------|
| 🔴   | 0    | — |
| 🟠   | 0    | — |
| 🟡   | 2    | row_filter 死字段 + Sm9UserKey g_precomp 未清零 |

---

## 🟡-1 `SandboxPolicy.row_filter` 声明但生产路径不执行

- **位置**: `src/storage/sandbox/sandbox_helpers.rs:21`
- **现状**: `SandboxPolicy` 声明 `row_filter: Option<Value>`，注释写"自动注入到查询中"。
  `SandboxRegistry::check()` (`src/storage/sandbox.rs:61-127`) 仅校验
  `allowed_operations` / `allowed_tables` / `max_qps`，从不读取 `row_filter`。
- **验证**: `grep -rn "row_filter" src/` 除声明与测试外零命中（bench 的 `bench_row_filter` 与沙箱无关）。
- **影响**: 依赖沙箱做行级多租户隔离的场景（doc 示例 `{"tenant_id":"t-001"}`）形同虚设，
  同表租户互见全量数据。
- **反证**: 尝试在 `dispatch_guard.rs` / `actuate.rs` / SQL router 中寻找注入点，均未发现。
- **修复建议**: 若仍需要该能力，在 `check()` 返回许可后，由调用方（如 `dispatch.rs`）
  将 `row_filter` JSON 拼入 `WHERE`；否则移除字段避免误导。

---

## 🟡-2 `Sm9UserKey::g_precomp` 不在 Drop 时清零

- **位置**: `src/crypto/sm9/key.rs:252` (字段) + `src/crypto/sm9/key.rs:259-265` (Drop)
- **现状**: `Sm9UserKey::drop` 仅清零 `private_key.x/y` 与 `private_scalar`，
  `master_public`（G2 公钥，可接受）与 `g_precomp: Fp12`  untouched。
- **验证**: `src/crypto/field/fp12.rs:33` 为 plain struct，未 derive `ZeroizeOnDrop`。
- **影响**: `g_precomp` 是 SM9 签名的配对预计算结果，残留内存可被有读内存能力的攻击者
  利用，降低签名伪造成本。
- **反证**: `GmCryptoProvider` 持有 `Sm9UserKey`，在 `drop` 链上触发该路径；生产 I/O
  `seal_record/open_record` 都会用到 `g_precomp`。
- **修复建议**: 为 `Fp12`（及同族 `Fp2/Fp4/Fp6`）补充 `ZeroizeOnDrop`，或在
  `Sm9UserKey::drop` 中手动 `self.g_precomp.zeroize()`。

---

## 模块状态

| 文件 | 结论 |
|------|------|
| `sandbox.rs` |  wired，QPS 滑动窗口修复到位；`check` 需 `&mut` 与 `Mutex` 配合正常 |
| `sandbox_helpers.rs` | 测试覆盖充分，类型 derive 完整 |
| `secure_record/codec.rs` | v1/v2 兼容解码正确，偏移量注释与实现一致 |
| `secure_record/provider.rs` | trait 设计合理，默认方法消除双 provider 重复 |
| `secure_record/provider_utils.rs` | SM4-GCM/nonce/SM2 验签共享实现，随机源失败已向上传播 |
| `secure_record/record_ops.rs` | H100 nonce 防重放链路闭环（hash 含 nonce + verify 重算） |
| `secure_record/selector.rs` | `provider_from_config` 已被 `bitcask_backend` 生产调用 |
| `secure_record/gmcrypto_provider.rs` | SM9 DEK 封装/解封正确，`from_env` 强制 `PKSDB_SM9_MASTER_KEY` |
| `secure_record/internal_provider.rs` | SM9 wrap/unwrap 返回错误，职责清晰 |

---

## 100% 源码核验章

- **核验日期**: 2026-08-07
- **核验范围**: 本报告 2 🟡 逐条 Read + grep 验证
- **结论**: 2/2 已核实，全部确认有效：
  - 🟡-1 `SandboxPolicy.row_filter` 死字段 → `grep -rn "row_filter" src/` 仅 `sandbox_helpers.rs:21` 声明 + 测试，`sandbox.rs:61-127` `check()` 不读取，`dispatch_guard.rs`/`dispatch.rs`/`actuate.rs` 均无注入点
  - 🟡-2 `Sm9UserKey::g_precomp` 未清零 → `key.rs:258-262` Drop 仅 zeroize private_key.x/y + private_scalar，`fp12.rs:33` 为 plain struct 无 ZeroizeOnDrop
- **覆盖状态**: 所有"零生产调用方"声明经 `grep -rn` 全仓排除 `_tests.rs` 验证
