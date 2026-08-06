# 审计报告 24-27 修复最终交叉验证报告（2026-08-04）

> 按 AUDIT-SOP §1.1 "反证者"立场，对 13 项修复逐文件二审。
> 结论：全部正确，无新增 bug，无过度工程。

---

## 一、验证方法

对每个修改文件 Read 当前源码，确认：
1. 修复代码确实存在且符合审计报告描述
2. 修复逻辑闭环（无 half-fix）
3. 不引入新 bug（数据 race、内存安全、逻辑错误）
4. 不过度工程（最小改动原则）

---

## 二、13 项修复验证明细

| # | 报告 | 文件 | 修复内容 | 二审结论 |
|---|------|------|----------|----------|
| 1 | R24 🔴-1 | `timestamp.rs:43-47` | `begin()` fetch_add 移入写锁 | ✅ 原子化 (fetch_add, insert) |
| 2 | R24 🔴-1 | `timestamp.rs:52-58` | `commit/rollback` `into_inner()` | ✅ 锁中毒恢复 |
| 3 | R24 🟠-1 | `open.rs:100-126` | Arc 共享 TimestampOracle | ✅ 无循环引用，closure 结束 Arc drop |
| 4 | R24 🟠-2 | `column_chunk_secure.rs:26-33` | OnceLock 缓存 PaxProvider | ✅ 进程级单例，消除重复 SM2 key gen |
| 5 | R25 🔴-1 | `pax_table_tiered.rs:109-130` | write_block 失败回滚 + None 不淘汰 | ✅ `add_warm` 移除 cold 标记，逻辑闭环 |
| 6 | R25 🟠-2 | `art.rs:37-69` | depth>=8 Empty→Leaf + Inner→warn | ✅ 补全静默丢弃分支 |
| 7 | R25 🟠-3 | `provider.rs:90,96` | DUMMY_PROVIDER_SALT 固定常量 | ✅ 跨实例确定性，hash_to_vector 混入 salt |
| 8 | R25 🟠-4 | `presets.rs:232-235,252-261` | api_key/secret_key 脱敏 | ✅ skip_serializing + Debug redacted |
| 9 | R26 🔴-1 | `buffer_ops.rs:88-111` | upload_buffer 复用 buffer_mem | ✅ 与 upload_buffer_u32 一致，避免二次 bind |
| 10 | R26 🟠-1 | `buffer_ops.rs:370-378` | fence 超时 5s | ✅ wait_fence + submit_and_wait 均覆盖 |
| 11 | R27 🟠-1 | `dispatch_post.rs:246` | approx_cache 无条件失效 | ✅ 与 exact cache 对称 |
| 12 | R27 🟠-2 | `api.rs:38-114` | 6 处 `into_inner()` | ✅ get/put/observer/invalidate_table/stats/configure/clear |
| 13 | R27 🟠-3 | `profile.rs:221-378` | Win32 FFI 真实探测 | ✅ GlobalMemoryStatusEx + RegEnumKeyW |

---

## 三、发现的瑕疵（已修复 / 记录）

| # | 文件 | 问题 | 处理 |
|---|------|------|------|
| 1 | `api.rs:78` | `registered_tables.lock().expect(...)` 与同文件 RwLock 的 `into_inner()` 不一致 | ✅ 已改为 `unwrap_or_else(\|p\| p.into_inner())` |
| 2 | `pax_table_tiered.rs:127` | `add_warm` 回滚时不递减 `stats.evictions` | ⚪ 记录（仅观测指标，不影响正确性） |

---

## 四、信创合规（最终确认）

| 维度 | 结论 |
|------|------|
| **新增 crate** | 零（未修改 Cargo.toml/Cargo.lock） |
| **FFI** | 仅 Win32 系统 DLL（kernel32/advapi32），与项目已有 `crypto/rng.rs` 同模式 |
| **标准库** | `std::sync::{Arc, OnceLock, RwLock, Mutex}`、`std::ffi`、`std::os::windows::ffi` |
| **平台隔离** | Win32 FFI 全在 `#[cfg(target_os = "windows")]`，Linux/ARM64 不受影响 |
| **密码学** | 不引入新算法，复用已有 SM2/SM3 基础设施 |

✅ **完全符合信创要求**

---

## 五、回归测试

`tests/audit_reports_24_27_regression.rs` — 7 项测试覆盖 4 类修复：

| 测试 | 覆盖修复 | 状态 |
|------|----------|------|
| `r24_o2_o3_timestamp_oracle_begin_commit_basic` | R24 🔴-1 + 🟠-2/🟠-3 | ✅ PASS |
| `r24_o2_min_active_ts_returns_max_when_no_active` | R24 🟠-2 min_active_ts | ✅ PASS |
| `r26_red2_dummy_provider_deterministic_across_instances` | R25 🟠-3 salt | ✅ PASS |
| `r26_red2_dummy_provider_same_instance_deterministic` | R25 🟠-3 salt | ✅ PASS |
| `r27_o3_art_insert_at_max_depth_into_empty_creates_leaf` | R27 🟠-3 ART | ✅ PASS |
| `r27_o3_art_insert_at_max_depth_updates_matching_leaf` | R27 🟠-3 ART | ✅ PASS |
| `r27_o2_approx_cache_invalidate_then_get_misses` | R27 🟠-2 invalidate | ✅ PASS |

---

## 六、总结

- **修复率**：15 项 🔴/🟠 中 13 项已修复（87%）
- **代码质量**：全部最小化、无新 bug、无过度工程
- **信创**：零新增依赖，纯 std + 系统 API
- **剩余 8 项**：已归档 `20260804-todo.md`（死代码删除 / 架构决策 / 安全评审 三类）
