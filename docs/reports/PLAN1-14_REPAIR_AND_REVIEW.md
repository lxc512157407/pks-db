# Plan 1-14 返修与复验作战文档

> 生成时间：2026-06-22  
> 角色：审核者  
> 原则：不采信总结报告，不采信 Plan 签字，不盲信当前源码；只以当前磁盘源码、git 状态、调用链、测试断言和实跑结果作为证据。

---

## 0. 当前审核结论

Plan 1-14 当前不能整体签收。

第一轮实跑已确认以下门禁失败：

| 门禁 | 当前结果 | 性质 |
|---|---:|---|
| `cargo fmt --check` | exit 1 | 格式阻断 |
| `cargo check --all-targets` | exit 101 | 全目标编译阻断 |
| `cargo clippy --all-targets -- -D warnings` | exit 101 | Clippy 零容忍阻断 |
| `cargo test --lib` | exit 101 | lib 测试编译阶段阻断 |
| Plan 1-14 核心专项测试集合 | exit 101 | 编译阶段阻断 |
| `scripts/pre-commit.ps1 -Check file-length` | exit 0 | 通过 |
| `scripts/pre-commit.ps1 -Check test-ratio` | exit 1 | 铁律 16 阻断 |

当前最关键根因：Plan 14 相关优化破坏 Windows/MSVC 全目标编译，导致 Plan 1-13 的专项测试也无法被可靠复验。

---

## 1. 证据基线

### 1.1 仓库状态

第一轮审核前已确认：

- `git status --short`：无输出，工作区干净。
- `git diff --stat`：无输出，无未提交改动。
- 当前 HEAD：`a2da74a (HEAD -> master, origin/master, origin/HEAD)`。

解释：这只能证明当前磁盘源码等于 HEAD 提交状态，不能证明 HEAD 本身没有错误提交或假修复。

### 1.2 本文档证据规则

后续返修与复验必须满足：

1. 先读源码，再改源码。
2. 修改源码前检查文件行数和目标函数余量。
3. 修改后必须 PowerShell 直读磁盘验证关键字符串落盘。
4. 所有验收必须实跑命令，不能引用文档数字。
5. 测试失败必须追到测试断言、调用入口、实现路径和根因。
6. 不允许通过 `#[allow]`、`#[ignore]`、弱断言、删测试来掩盖问题。

---

## 2. 阻断项清单与修复方案

### B1. `sm9_benchmark` 格式串编译错误

**位置**：`src/bin/sm9_benchmark.rs`

**实测错误**：

```text
error: argument never used
src\bin\sm9_benchmark.rs:144:66
let _ = writeln!(out, "{}: 0/{} (no samples)", name, ok, total);
```

**根因**：格式串只有两个占位符，但传入三个参数。

**修复方案**：

将输出改为明确表达成功样本数和总样本数：

```rust
let _ = writeln!(out, "{}: {}/{} (no samples)", name, ok, total);
```

**复验命令**：

```powershell
cargo check --all-targets
cargo test --test sm9_pairing_correctness_tests --no-fail-fast
```

**签收标准**：该错误不再出现；`sm9_benchmark` bin target 参与 `cargo check --all-targets` 编译通过。

---

### B2. `montgomery.rs` MULX inline asm 不兼容 Windows/MSVC

**位置**：`src/crypto/field/montgomery.rs`

**实测错误**：

```text
error: unknown token in expression
src\crypto\field\montgomery.rs:129:10
"mov {a0}, %rdx"
```

同类错误共 55 个，集中在 `mul_wide_mulx_unchecked` 的 `std::arch::asm!`。

**根因**：

当前目标为 `x86_64-pc-windows-msvc`。Rust inline asm 在该目标默认使用 Intel 风格语法，而源码写的是 AT&T 风格寄存器和寻址：

- `%rax`
- `%rdx`
- `0({r})`
- `8({b})`
- `adc $0, ...`

导致 MSVC 目标解析失败。

**修复原则**：

优先保证跨平台编译正确，再考虑平台加速。不得为了通过编译删除 Barrett 纯 Rust fallback。

**推荐修复方案 A（首选，最小风险）**：

仅在非 Windows/MSVC x86_64 平台启用 MULX asm，Windows/MSVC 强制走纯 Rust fallback。

```rust
#[cfg(all(target_arch = "x86_64", not(target_env = "msvc")))]
#[target_feature(enable = "bmi2")]
unsafe fn mul_wide_mulx_unchecked(...) -> [u64; 8] { ... }

pub fn mul_wide_fast(a: &U256, b: &U256) -> [u64; 8] {
    #[cfg(all(target_arch = "x86_64", not(target_env = "msvc")))]
    {
        if has_bmi2() {
            unsafe { return mul_wide_mulx_unchecked(&a.words, &b.words); }
        }
    }
    mul_256x256(a, b)
}
```

同时将 `has_bmi2()` 的检测也收窄到相同 cfg，避免 MSVC 下保留无用分支。

**备选修复方案 B（后续性能专项）**：

重写为 Intel 语法 asm，或者使用 `core::arch::x86_64::_mulx_u64` intrinsic。但这需要额外正确性测试和性能对比，不建议作为当前解阻断的第一步。

**复验命令**：

```powershell
cargo check --all-targets
cargo test --lib
cargo test --test sm9_pairing_correctness_tests --no-fail-fast
```

**签收标准**：

- Windows/MSVC 下不再编译 MULX asm 分支。
- `mul_wide_fast` 仍调用 `mul_256x256` fallback。
- SM9 配对与 field algebra 测试通过。
- 不允许用删除 `mul_mod_fast` 或跳过 SM9 测试来解决。

---

### B3. Clippy deprecated：`hash_to_g2` 被 re-export

**位置**：`src/crypto/sm9/mod.rs`

**实测错误**：

```text
error: use of deprecated function `crypto::sm9::g2::hash_to_g2`
src\crypto\sm9\mod.rs:28:73
```

**根因**：

`hash_to_g2` 已标注 deprecated，因为未乘 cofactor h2；但 `sm9/mod.rs` 仍公开 re-export，`-D warnings` 下变为错误。

**修复方案**：

优先检查外部调用点：

```powershell
rg "hash_to_g2" src tests
```

若仅内部或测试使用：

- 从 `pub use g2::{...}` 中移除 `hash_to_g2` re-export；
- 需要保留内部测试访问时，通过模块内路径或专门测试接口处理；
- 不得 `#[allow(deprecated)]` 掩盖。

**复验命令**：

```powershell
cargo clippy --all-targets -- -D warnings
cargo test --test sm9_pairing_correctness_tests --no-fail-fast
```

**签收标准**：

- `cargo clippy --all-targets -- -D warnings` 不再报 deprecated。
- `hash_to_g2` 的已知风险仍保留在源码注释或 deprecated 标注中，不能伪装为已修复。

---

### B4. Clippy dead_code：SM4 `SBOX`

**位置**：`src/crypto/sm4/mod.rs`

**实测错误**：

```text
error: constant `SBOX` is never used
src\crypto\sm4\mod.rs:39:7
```

**根因**：

`SBOX` 仅供 KAT/穷尽对照使用，但目前位于 `#[cfg(test)]` 下，在 lib test 编译中仍被视为未使用。

**修复方案优先级**：

1. 优先确认 `SBOX` 是否仍被任何测试真实使用。
2. 若测试已经迁移到 `tests/sm4_sbox_bitsliced_tests.rs` 并不需要私有 `SBOX`，应删除该内联测试专用常量，避免假保留。
3. 若确实需要对照国标 SBOX，应将测试对照表迁移到 `tests/`，不要留在 `src/crypto/sm4/mod.rs` 造成铁律 16 违规。

**禁止方案**：

- 禁止直接 `#[allow(dead_code)]`，除非附带死代码调查结论并证明该常量未来必须保留。

**复验命令**：

```powershell
cargo clippy --all-targets -- -D warnings
cargo test --test sm4_kat_tests --test sm4_sbox_bitsliced_tests --no-fail-fast
powershell -ExecutionPolicy Bypass -File scripts/pre-commit.ps1 -Check test-ratio
```

**签收标准**：

- SM4 KAT 和 bitsliced 对照测试仍通过。
- `src/crypto/sm4/mod.rs` 不再触发 dead_code。
- 铁律 16 比例不再因该文件失败。

---

### B5. Clippy needless_range_loop：PLA/LIPP 训练评估

**位置**：`src/storage/learned_index_pla/self_designing.rs`

**实测错误**：

```text
error: the loop variable `i` is only used to index `keys`
src\storage\learned_index_pla\self_designing.rs:105:18
```

**当前代码意图**：用训练数据驱动 `lipp.lookup`，让 `exact_hit_rate()` 有真实 lookup 统计。

**修复方案**：

```rust
for key in keys {
    let _ = lipp.lookup(*key);
}
```

**复验命令**：

```powershell
cargo clippy --all-targets -- -D warnings
cargo test --lib learned_index_pla --no-fail-fast
```

**签收标准**：

- Clippy 不再报 `needless_range_loop`。
- LIPP lookup 统计行为保持不变。

---

### B6. `cargo fmt --check` 失败

**涉及文件**：

- `src/bin/sm9_benchmark.rs`
- `src/crypto/sm9/mod.rs`
- `src/protocol/filter.rs`
- `src/storage/bitcask/engine/mod.rs`
- `src/storage/learned_index_pla/self_designing.rs`
- `tests/ec_rcb_tests.rs`
- `tests/sm9_pairing_correctness_tests.rs`

**修复方案**：

运行：

```powershell
cargo fmt
```

然后立刻验证：

```powershell
cargo fmt --check
```

**签收标准**：`cargo fmt --check` exit 0。

---

### B7. 铁律 16 测试比例失败

**实测命令**：

```powershell
powershell -ExecutionPolicy Bypass -File scripts/pre-commit.ps1 -Check test-ratio
```

**实测失败**：

| 文件 | 测试行 / 正式行 | 比例 |
|---|---:|---:|
| `src/crypto/ec.rs` | 128 / 182 | 70% |
| `src/crypto/ec_rcb.rs` | 74 / 198 | 37% |
| `src/crypto/sm4/mod.rs` | 245 / 37 | 662% |

**修复方案**：

1. 读取三个文件中的 `#[cfg(test)] mod tests`。
2. 分类测试：
   - public API 行为测试迁移到 `tests/`；
   - 私有函数必要测试如果保留，必须满足 ≤30%；
   - 密码学 KAT 优先放 `tests/*_kat_tests.rs` 或专项 `tests/*_tests.rs`。
3. 对必须测试的私有函数，优先通过 public API 间接测；必要时使用 `#[doc(hidden)] pub`，禁止 `#[cfg(test)] pub`。
4. 迁移后跑对应测试，确认没有弱化断言。

**复验命令**：

```powershell
powershell -ExecutionPolicy Bypass -File scripts/pre-commit.ps1 -Check test-ratio
cargo test --test ec_rcb_tests --test sm4_kat_tests --test sm4_sbox_bitsliced_tests --test sm2_kat_tests --no-fail-fast
```

**签收标准**：

- test-ratio exit 0。
- 不以删除测试或降低断言换通过。
- 迁移前后测试覆盖的行为点必须一一对应。

---

## 3. 返修执行顺序

必须按以下顺序执行，避免被编译层阻断污染判断：

1. **修 B2 Montgomery MSVC 编译阻断**。
2. **修 B1 sm9_benchmark 格式串错误**。
3. **运行 `cargo check --all-targets`**，确认全目标至少可编译。
4. **修 B3/B4/B5 Clippy 阻断**。
5. **运行 `cargo clippy --all-targets -- -D warnings`**。
6. **运行 `cargo fmt` 并验证 `cargo fmt --check`**。
7. **修 B7 铁律 16 测试比例**。
8. **运行 Plan 1-14 核心专项测试集合**。
9. **运行全量回归**。
10. **逐 Plan 追源码与测试断言，重新签收或打回**。

---

## 4. 复验命令矩阵

### 4.1 全局门禁

```powershell
cargo fmt --check
cargo check --all-targets
cargo clippy --all-targets -- -D warnings
cargo test --lib
cargo test --all-targets --no-fail-fast
powershell -ExecutionPolicy Bypass -File scripts/pre-commit.ps1 -Check file-length
powershell -ExecutionPolicy Bypass -File scripts/pre-commit.ps1 -Check test-ratio
```

### 4.2 Plan 1 核心复验：配置与错误

```powershell
cargo test --test config_tests --test config_env_override_tests --test config_override_tests --test config_hierarchy_tests --test error_tests --no-fail-fast
```

额外源码审查点：

- `PksError` 是否实现 `source()` 且不丢链。
- Display 是否不暴露内部路径。
- `PKS_` 环境变量覆盖是否优先级最高，非法值是否报错而非静默回退。

### 4.3 Plan 2/14 核心复验：国密安全

```powershell
cargo test --test sm3_kat_tests --test sm4_kat_tests --test sm2_kat_tests --test sm9_kat_tests --test sm4_sbox_bitsliced_tests --test ec_rcb_tests --test sm9_pairing_correctness_tests --no-fail-fast
```

额外源码审查点：

- SM2/SM9 私钥 Drop + zeroize。
- SM2/SM9 比较路径常量时间。
- SM4 生产路径不再查表。
- SM9 `hash_to_g2` cofactor 风险不得伪装成已修复。

### 4.4 Plan 3 核心复验：数据正确性

```powershell
cargo test --test data_correctness_tests --test zone_map --test plan0_zone_map_coverage_tests --test persistence_tests --test wal_tests --no-fail-fast
```

额外源码审查点：

- vLog 持久化路径是否真实落盘。
- zone map 边界条件是否精确断言。

### 4.5 Plan 4 核心复验：多实例隔离

```powershell
cargo test --test multi_instance_tests --no-fail-fast
```

额外源码审查点：

- 不只 grep `ENTITY_GRAPH`，还要查 `once_cell::sync::Lazy`、`static` 是否仍承载跨实例状态。
- PksDb / DsqpExecutor / TableState 是否持有实例级状态。

### 4.6 Plan 5 核心复验：架构正交化

```powershell
cargo test --test plan5_architecture_tests --test table_composition_tests --test pipeline_core_tests --no-fail-fast
```

额外源码审查点：

- `pipeline_core` 是否在编译树内。
- `TableHandle` 是否不仅存在，而且由 create_table 生产路径注册。
- `ConfigHolder` 是否真实被 `update_config/export_config/config` 消费。

### 4.7 Plan 6/18 相关复验：插件架构

```powershell
cargo test --test plugin_registry_tests --test plugin_integration_tests --test engine_plugin_impl_tests --no-fail-fast
bash scripts/check-plugin-naming.sh
```

Windows 下若 bash 不可用，需要 PowerShell 等价脚本或 CI 明确 Linux 跑该项。

### 4.8 Plan 7/9/10 核心复验：质量、测试、工具

```powershell
cargo test --test ci_scripts_tests --test cli_tests --test backup_tests --test metrics_tests --no-fail-fast
powershell -ExecutionPolicy Bypass -File scripts/pre-commit.ps1 -Check all
```

注意：`pre-commit.ps1 -Check all` 默认不跑 Full；最终签收还必须跑全量 cargo 命令。

### 4.9 Plan 8 核心复验：GPU/列存 JOIN/持久化/DBSP

```powershell
cargo test --test columnar_join_tests --test gpu_pipeline_tests --test gpu_buffer_pool_tests --test gpu_fence_sync_tests --test watermark_persistence_tests --test zset_view_tests --no-fail-fast
```

额外源码审查点：

- 标注 GPU 的路径是否真实调用 GPU shader；否则必须保持 Partial/Stub。
- `columnar_join` 是否真实读取列数据，而不是行式 Hash Join 伪装。

---

## 5. 逐 Plan 签收口径

### 5.1 不允许签收的情况

出现任一情况即不得签收：

- `cargo check --all-targets` 失败。
- `cargo clippy --all-targets -- -D warnings` 失败。
- `cargo fmt --check` 失败。
- `scripts/pre-commit.ps1 -Check test-ratio` 失败。
- 测试被 `#[ignore]` 跳过但 Plan 声称通过。
- 测试只做 `assert!(result.is_ok())`，没有验证行为结果。
- 修复只是注释、日志、改名、创建对象但不消费。
- public API 或功能路径删除后没有等价行为测试。

### 5.2 可临时标记为“非本 Plan 责任”的条件

必须同时满足：

1. 有实跑失败证据。
2. 有 git 历史或源码证据证明失败早于本 Plan。
3. 当前 Plan 的修改没有触发该失败路径。
4. 有独立 `KNOWN_TEST_FAILURES` 或等价清单记录，并且每项有 owner/根因/复验命令。

否则一律不能用“pre-existing”带过。

---

## 6. 修改后的落盘验证要求

每个源码文件修改后必须执行 PowerShell 直读磁盘验证，示例：

```powershell
$c = Get-Content src/crypto/field/montgomery.rs -Raw
$c -match 'not\(target_env = "msvc"\)'
$c -match 'mul_wide_mulx_unchecked'
```

对于删除旧代码，还要验证旧字符串不存在：

```powershell
$c -match 'mov \{a0\}, %rdx'
```

如果返回仍为 True，说明旧 AT&T asm 仍在 MSVC 编译范围内，不能签收。

---

## 7. 返修完成后的审核输出格式

返修完成后，审核者必须输出以下表格：

| Plan | 结论 | 源码证据 | 测试证据 | 剩余风险 |
|---|---|---|---|---|
| Plan 1 | 通过/打回 | 文件+行号 | 命令+exit code | 风险说明 |
| ... | ... | ... | ... | ... |
| Plan 14 | 通过/打回 | 文件+行号 | 命令+exit code | 风险说明 |

禁止只写“全部通过”。

---

## 8. 当前建议

先修编译阻断，不要继续扩大功能修改。当前最小可行返修批次：

1. `montgomery.rs` MSVC fallback。
2. `sm9_benchmark.rs` 格式串。
3. `hash_to_g2` re-export。
4. `SBOX` dead_code / 测试迁移。
5. `self_designing.rs` iterator 改写。
6. `cargo fmt`。
7. 铁律 16 三个 crypto 文件测试迁移。

该批次完成后再进行 Plan 1-14 逐项复验。
