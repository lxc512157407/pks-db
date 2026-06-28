---
name: "fuzz-harness-builder"
description: "为高风险解析器/校验器生成 cargo-fuzz harness 并执行 fuzz 测试。当用户提到 fuzz、fuzzing、模糊测试、cargo-fuzz、libfuzzer、crash 复现、解析器健壮性、never-panic 验证、harness 生成时触发。本技能聚焦攻击面入口（parse_*/validate_*/from_*），发现 crash 后通过 inject 回写为 tier=F 任务。"
---

# Fuzz Harness Builder 技能

> **定位**：覆盖率与 mutation testing 都测"已知输入"，fuzz 测试测"未知输入"——随机发现崩溃、panic、未定义行为。
> **前置工具**：cargo-fuzz 0.13.2（已安装）
> **闭环角色**：对高风险解析器生成 harness → 跑短期 fuzz → 发现 crash → 通过 [coverage-task-ops.ps1](../../../scripts/coverage-task-ops.ps1) inject 回写 tier=F 任务 → 修复 + 回归测试

---

## 0. 与测试系统的呼应关系

```
[fuzz 发现未知 crash]                          [回写新任务]              [修复+回归]
fuzz-harness-builder  →  inject -Tier F  →  coverage-task-ops  →  test-quality-hardening
跑 cargo-fuzz                ↓                  claim F 任务              补回归测试
发现 panic/OOB          coverage-tasks-lock        ↑                     complete
                             注入 pending              │
                                                      │
                  [crash 转回归测试]                              [KAT 更新]
                  把 crash input 固化为                  crypto 模块的 crash
                  tests/<mod>_fuzz_crash_tests.rs      需要补 KAT 向量
```

**与 mutation-testing-runner 的分工**：
- mutation testing：故意改源码，看测试能否抓（验证测试有效性）
- fuzz：不改源码，随机喂输入，看程序是否崩（验证实现健壮性）
- 两者互补，不重叠

---

## 1. 前置确认

```powershell
cargo fuzz --version
# 预期：cargo-fuzz 0.13.2
```

cargo-fuzz 要求项目有 `[[bin]]` 或 lib。PKS-DB 是 lib crate，需要创建 fuzz 子 crate：

```powershell
# 首次初始化（仅在 fuzz/ 目录不存在时执行）
cd F:\datachain\pks-db
cargo fuzz init
# 这会创建 fuzz/Cargo.toml, fuzz/fuzz_targets/fuzz_target_1.rs
```

**注意**：fuzz 子 crate 是独立 crate，不进 dev-dependencies，放 `fuzz/` 目录。

---

## 2. 识别 fuzz 目标

扫描 src/ 中高风险函数（攻击面入口）：

```powershell
# 查找 parse_*, validate_*, from_*, decode_* 等 pub fn
Select-String -Path 'F:\datachain\pks-db\src\**\*.rs' -Pattern 'pub fn (parse_|validate_|from_|decode_|deserialize_)' |
  Select-Object Path, LineNumber, Line |
  Format-Table -AutoSize
```

**优先级**（按 crash 代价）：

| 优先级 | 函数类型 | 典型位置 | 风险 |
|--------|---------|---------|------|
| P0 | `parse_filter` / `parse_request` | src/protocol/ | 外部输入入口 |
| P0 | `validate_*` | src/protocol/validate.rs | 攻击面校验 |
| P1 | `from_bytes_*` / `from_hex` | src/crypto/big_int/ | 反序列化 |
| P1 | `Bitmap::set/get` | src/storage/field_index/ | 索引边界 |
| P2 | `PksConfig::load` | src/config/ | 配置解析 |
| P3 | 内部纯函数 | 各处 | 低风险（输入已校验） |

---

## 3. harness 生成模板

每个 fuzz 目标生成一个 harness 文件 `fuzz/fuzz_targets/<name>.rs`：

### 模板 A：JSON 解析器（最常见）

```rust
// fuzz/fuzz_targets/parse_filter.rs
#![no_main]
use libfuzzer_sys::fuzz_target;
use serde_json::Value;

// 对应 src/protocol/filter.rs 的 parse_filter 函数
// 铁律 17：never-panic 是核心不变量
fuzz_target!(|data: &[u8]| {
    // 任意字节流转 JSON
    if let Ok(json) = serde_json::from_slice::<Value>(data) {
        // 任意合法/非法 JSON 都不应 panic
        let _ = std::panic::catch_unwind(|| {
            pks_db::protocol::filter::parse_filter(&json)
        });
    }
});
```

### 模板 B：字节反序列化（密码学/二进制）

```rust
// fuzz/fuzz_targets/u256_from_bytes.rs
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // 任意长度字节流，不应 panic
    let _ = std::panic::catch_unwind(|| {
        let _ = pks_db::crypto::big_int::u256::U256::from_bytes_be(data);
    });
});
```

### 模板 C：配置加载

```rust
// fuzz/fuzz_targets/config_load.rs
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = std::panic::catch_unwind(|| {
            // 写临时文件再加载（避免工作目录依赖，铁律 17）
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("fuzz.toml");
            std::fs::write(&path, text).unwrap();
            let _ = pks_db::config::PksConfig::load(&path);
        });
    }
});
```

### 模板 D：索引/位运算

```rust
// fuzz/fuzz_targets/bitmap_set_get.rs
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if data.len() < 4 { return; }
    let pos = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    let _ = std::panic::catch_unwind(|| {
        let mut bm = pks_db::storage::field_index::bitmap::Bitmap::new();
        bm.set(pos);
        let _ = bm.get(pos);
    });
});
```

---

## 4. 注册并运行 harness

### 4.1 注册到 fuzz/Cargo.toml

```toml
# fuzz/Cargo.toml（cargo fuzz init 生成，需手动补 [[bin]]）
[[bin]]
name = "parse_filter"
path = "fuzz_targets/parse_filter.rs"
test = false

[[bin]]
name = "u256_from_bytes"
path = "fuzz_targets/u256_from_bytes.rs"
test = false
```

### 4.2 短期 smoke fuzz（60 秒）

```powershell
cd F:\datachain\pks-db
# smoke run：快速验证 harness 能跑，抓明显 crash
cargo fuzz run parse_filter -- -max_total_time=60 -max_len=4096

# 参数：
#   -max_total_time=60   总跑 60 秒
#   -max_len=4096        单个输入最大 4KB（解析器够用）
#   -only_ascii=1        仅 ASCII（可选，加速）
```

### 4.3 长期 fuzz（过夜，可选）

```powershell
# 深度 fuzz：跑数小时，发现深层 crash
cargo fuzz run parse_filter -- -max_total_time=3600 -workers=4
# 多 harness 并行（不同终端）
cargo fuzz run u256_from_bytes -- -max_total_time=3600
```

---

## 5. 处理 crash

### 5.1 复现 crash

cargo-fuzz 会输出 crash input 文件：

```
==1234== ERROR: libFuzzer: deadly signal
Test unit written to fuzz/artifacts/parse_filter/crash-abc123...
```

复现：
```powershell
cargo fuzz run parse_filter fuzz/artifacts/parse_filter/crash-abc123
```

### 5.2 分析 crash 类型

| crash 类型 | 含义 | 严重度 |
|-----------|------|--------|
| panic | unwrap/索引越界/除零 | 高（必须修） |
| stack overflow | 无限递归 | 高（DoS） |
| ASAN: heap-buffer-overflow | 内存越界 | Critical |
| ASAN: use-after-free | 释放后使用 | Critical |
| timeout | 死循环 | 中（DoS） |

### 5.3 固化为回归测试

把 crash input 转成 tests/ 下的回归测试（铁律 16：放 tests/ 目录）：

```rust
// tests/protocol_filter_fuzz_crash_tests.rs
use serde_json::json;

/// 回归测试：parse_filter 对任意输入不应 panic
/// crash input 来源：fuzz/artifacts/parse_filter/crash-abc123
#[test]
fn parse_filter_survives_known_crash_input_abc123() {
    let crash_json = json!({"$gt": {"nested": {"deeply": [null, true, -1.0]}}});
    // 不应 panic（修复后应返回 Err 或合理降级）
    let result = std::panic::catch_unwind(|| {
        pks_db::protocol::filter::parse_filter(&crash_json)
    });
    assert!(result.is_ok(), "parse_filter 不应 panic，即使输入畸形");
}
```

### 5.4 注入为新任务

```powershell
powershell -ExecutionPolicy Bypass -File F:\datachain\pks-db\scripts\coverage-task-ops.ps1 `
  -Action inject `
  -AgentId 'fuzz-runner' `
  -InjectTier 'F' `
  -InjectPath 'src/protocol/filter.rs' `
  -InjectReason "fuzz crash: parse_filter panic on deeply nested null，crash 文件 fuzz/artifacts/parse_filter/crash-abc123"
```

inject 后，该任务优先级最高（F 档），会被加固 agent 优先认领。

---

## 6. 密码学模块的特殊处理

crypto/ 模块的 crash 尤其严重（可能泄露密钥或导致签名错误）：

| crash 类型 | 额外要求 |
|-----------|---------|
| 任意 panic | 必须修复（铁律：禁止 panic） |
| 计时泄漏 | 需要恒定时间验证 |
| 越界读 | 可能泄露内存中的密钥 |

**crypto 模块 fuzz 发现的 crash 必须补 KAT**（铁律 17）：
- 把 crash input 对应的正确输出加入 KAT 测试向量
- 确保 fix 后的实现对相同输入产生稳定输出

---

## 7. CI 集成（可选，长期目标）

```yaml
# .github/workflows/fuzz.yml（参考）
fuzz-smoke:
  runs-on: ubuntu-latest
  steps:
    - uses: actions/checkout@v4
    - run: cargo install cargo-fuzz
    - name: Smoke fuzz (60s per target)
      run: |
        for target in parse_filter u256_from_bytes config_load; do
          cargo fuzz run $target -- -max_total_time=60 -max_len=4096
        done
```

**注意**：fuzz 是概率性测试，CI 中只跑 smoke（60s），深度 fuzz 在本地/专用机器跑。

---

## 8. 不要做的事

- ❌ 不要把 harness 放 tests/ 目录（fuzz 是独立 crate，放 fuzz/fuzz_targets/）
- ❌ 不要在 harness 中 unwrap 输入（应 catch_unwind）
- ❌ 不要忽略 crash（即使"只是 panic"，也是健壮性缺陷）
- ❌ 不要把 fuzz crash 测试放 src/ 内嵌（违反铁律 16）
- ❌ 不要忘记给 crypto/ 的 crash 补 KAT

---

## 9. 与其他技能的协同（双写闭环）

| 协同技能 | 关系 | 触发条件 |
|---------|------|---------|
| [mutation-testing-runner](../mutation-testing-runner/SKILL.md) | **互补** | 它改源码测测试，我不改源码测实现 |
| [test-quality-hardening](../test-quality-hardening/SKILL.md) | **下游** | 我发现的 crash 由它加固为回归测试 |
| coverage-task-ops.ps1 inject | **下游** | crash 通过 inject 回写 tier=F |
| **test_knowledge_store** | **知识沉淀** | 每个 crash 必须记录为 test_quality_violations 表（对齐 TestQualityViolation 实体） |

### 发现 crash 后的双写（强制）

**步骤 1**：inject 回写任务
```
powershell -ExecutionPolicy Bypass -File F:\datachain\pks-db\scripts\coverage-task-ops.ps1 `
  -Action inject -InjectTier F -InjectPath 'src/protocol/filter.rs' `
  -InjectReason "fuzz crash: parse_filter panic on empty JSON object"
```

**步骤 2**：沉淀 crash 知识（喂母系统威胁情报 + RAG）
```
cargo run --example test_knowledge_store -- add-violation `
  --violation-type fuzz_crash `
  --gate-name GATE-13 `
  --reason 'panic: index out of bounds on empty field_ops' `
  --severity 5
```
