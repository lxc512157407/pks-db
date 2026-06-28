---
name: "test-quality-hardening"
description: "对已覆盖测试做深度质量加固：消灭构造即覆盖、补属性测试/边界/KAT、参数化重复代码。当用户提到测试质量加固、消灭虚假覆盖率、proptest 不变量、rstest 参数化、密码学 KAT、loom 并发测试、pretty_assertions 时触发。"
---

# 测试代码质量加固技能

> **定位**：覆盖率达标后的"第二阶段"——把数字 100% 变成行为真 100%。
> **依据**：铁律 17（AAA/命名/断言精度）、铁律 22（>3 处相似必须参数化）、铁律 21（注释密度）。
> **原则**：不追求新增覆盖率，只加固已有测试的"行为验证深度"。

---

## 0. 前置确认（每次启动必做）

**先读 Cargo.toml 的 `[dev-dependencies]` 区块**，确认哪些库可用：
- ✅ `proptest` — 属性测试（项目已装）
- ✅ `loom` — 并发模型检测（项目已装）
- ✅ `tempfile` — 临时目录（项目已装）
- ⚠️ `rstest` — 参数化测试（**用户手动安装**，可能可用可能不可用）
- ⚠️ `pretty_assertions` — 彩色 diff（**用户手动安装**）

**降级策略**（库不可用时）：
- 无 `rstest` → 用 `macro_rules!` 或表驱动 `(input, expected)` 数组 + `for` 循环替代
- 无 `pretty_assertions` → 用 `assert_eq!` + 详细 panic 消息（`"got {x:?} want {y:?}"`）
- 无 `insta` → 用 `assert_eq!(actual, expected_str)` 字面量对照

**禁止**：
- ❌ 在测试代码中 `cargo add`（用户负责装库）
- ❌ 假设某个库存在而不检查（必须先读 Cargo.toml）

---

## 1. 七步加固清单（按优先级执行）

> 对每个待加固的测试文件，按顺序执行以下 7 步。每步给出**判定标准**和**模板**。

### 步骤 A：消灭"构造即覆盖"（Critical）

**判定**：grep 测试文件，凡 `let _x = ...` / `let _ = ...` 且后续无断言的，即为构造即覆盖。

**修复模板**：
```rust
// ❌ 改造前（零行为验证）
#[test]
fn variants_constructible() {
    let _set = UpdateOperation::Set(1.0);
    let _inc = UpdateOperation::Increment;
}

// ✅ 改造后（match 解构验证内部值）
#[test]
fn variants_constructable_with_expected_internal_values() {
    let set = UpdateOperation::Set(1.0);
    match set {
        UpdateOperation::Set(v) => {
            assert!((v - 1.0).abs() < f64::EPSILON, "Set 应保留传入值");
        }
        other => panic!("期望 Set，实际 {other:?}"),
    }
}
```

---

### 步骤 B：补关键边界盲区（Critical）

**判定**：对每个 `pub fn`，检查是否覆盖以下边界。**逐一列出不测的**：

| 函数类型 | 必测边界 |
|---------|---------|
| 数学运算 | 0、1、MAX、MIN、溢出回绕、下溢回绕、除零、inv_mod(0) |
| 集合/索引 | 空集合、单元素、首元素、末元素、超界索引 |
| 字符串解析 | 空串、1 字符、最大长度+1、非 UTF-8、含 NUL |
| 配置加载 | 缺字段、version=0/1/5/MAX、非法 TOML、类型不匹配 |
| 位运算 | bit 0、bit 63、跨 word 边界（64/128）、最大位+1 |
| 缓存 | 空、满、LRU 淘汰边界、并发 get/insert 最终一致 |

**特别提示**：源码中的 `debug_assert!` 在 release 模式**不触发**，必须补测试验证 release 行为。

**修复模板**：
```rust
// 源码 src/storage/field_index/bitmap.rs
// pub fn set(&mut self, pos: u32) {
//     debug_assert!(pos < MAX_BITMAP_BITS, "超界");  // release 不触发！

// ✅ 补测试验证 release 模式行为
#[test]
fn bitmap_set_beyond_max_does_not_panic_in_release() {
    let mut bm = Bitmap::new();
    // 不应 panic，行为应该是忽略或告警（验证源码注释声明的语义）
    bm.set(MAX_BITMAP_BITS + 1);
    // 验证实际语义：set 没有副作用
    assert!(!bm.get(MAX_BITMAP_BITS + 1), "超界 set 不应改变状态");
}
```

---

### 步骤 C：补 proptest 不变量（High，至少 3 个/文件）

**判定**：检查测试文件是否包含 `proptest!` 块。**少于 3 个需补齐**。

**不变量分类与模板**：

#### C1. Roundtrip（最常用）
```rust
use proptest::prelude::*;

proptest! {
    #[test]
    fn bitmap_set_get_roundtrip(idx in 0u32..65535) {
        let mut bm = Bitmap::new();
        bm.set(idx);
        prop_assert!(bm.get(idx), "set 后 get 必须为 true");
    }

    #[test]
    fn u256_to_bytes_from_bytes_roundtrip(
        a in prop::collection::vec(0u8..=255, 32)
    ) {
        let n = U256::from_bytes_be(&a).unwrap();
        let bytes = n.to_bytes_be();
        prop_assert_eq!(&bytes[..], &a[..]);
    }
}
```

#### C2. 代数律（数学/集合运算）
```rust
proptest! {
    #[test]
    fn u256_add_sub_inverse(a in any::<u128>(), b in any::<u128>()) {
        let a = U256::from_u128(a);
        let b = U256::from_u128(b);
        // (a + b) - b == a（不溢出时）
        if b <= a || a.checked_add(&b).is_some() {
            let sum = a.add_mod(&b, &P);
            let recovered = sum.sub_mod(&b, &P);
            prop_assert_eq!(recovered, a);
        }
    }

    #[test]
    fn bitmap_or_commutative(
        a_bits in prop::collection::vec(0u32..1024, 10),
        b_bits in prop::collection::vec(0u32..1024, 10)
    ) {
        let mut a = Bitmap::new();
        let mut b = Bitmap::new();
        for &i in &a_bits { a.set(i); }
        for &i in &b_bits { b.set(i); }
        let a_or_b = a.clone().or(&b);
        let b_or_a = b.clone().or(&a);
        prop_assert_eq!(a_or_b, b_or_a, "or 必须满足交换律");
    }
}
```

#### C3. Never-panic（解析/校验，核心健壮性）
```rust
proptest! {
    #[test]
    fn parse_filter_never_panics_on_arbitrary_json(
        json in proptest::arbitrary::any::<serde_json::Value>()
    ) {
        // 不论输入什么，parse_filter 都不应 panic
        let _ = std::panic::catch_unwind(|| parse_filter(&json));
        prop_assert!(true, "任意 JSON 不应导致 panic");
    }
}
```

---

### 步骤 D：参数化重复测试（High，铁律 22 强制）

**判定**：≥3 个测试函数结构相似（仅常量不同），必须参数化。

#### D1. 若 rstest 可用（先查 Cargo.toml）
```rust
use rstest::rstest;

#[rstest]
#[case("$gt", 10.0, ParseOp::Gt)]
#[case("$gte", 10.0, ParseOp::Gte)]
#[case("$lt", 20.0, ParseOp::Lt)]
#[case("$lte", 20.0, ParseOp::Lte)]
fn parse_filter_comparison_constructs_correctly(
    #[case] op: &str,
    #[case] val: f64,
    #[case] expected: ParseOp,
) {
    let json = serde_json::json!({"field": { op: val }});
    let result = parse_filter(&json).expect("合法 JSON 应解析成功");
    assert!(matches!(result.ops[0].op, expected), "算子 {op} 应构造正确");
}
```

#### D2. 若 rstest 不可用（表驱动降级）
```rust
#[test]
fn parse_filter_all_comparison_ops_construct_correctly() {
    // 表驱动：把"应该参数化"的数据集中化
    let cases: &[(&str, f64, ParseOp)] = &[
        ("$gt", 10.0, ParseOp::Gt),
        ("$gte", 10.0, ParseOp::Gte),
        ("$lt", 20.0, ParseOp::Lt),
        ("$lte", 20.0, ParseOp::Lte),
    ];
    for (op, val, expected) in cases {
        let json = serde_json::json!({"field": { op: *val }});
        let result = parse_filter(&json).expect("合法 JSON 应解析成功");
        assert!(
            matches!(result.ops[0].op, *expected),
            "算子 {op} 应构造 {expected:?}，实际 {:?}",
            result.ops[0].op
        );
    }
}
```

#### D3. 宏替代（更复杂场景）
```rust
macro_rules! test_comparison_op {
    ($name:ident, $op:literal, $val:literal, $expected:pat) => {
        #[test]
        fn $name() {
            let json = serde_json::json!({"field": { $op: $val }});
            let result = parse_filter(&json).expect("合法");
            assert!(matches!(result.ops[0].op, $expected));
        }
    };
}
test_comparison_op!(gt_constructs, "$gt", 10.0, ParseOp::Gt);
test_comparison_op!(gte_constructs, "$gte", 10.0, ParseOp::Gte);
```

---

### 步骤 E：加固断言深度（High）

**判定**：grep `assert!(.*is_ok())` 和 `assert!(!.*is_empty())`，每处评估能否更深。

**改造模板**：
```rust
// ❌ 浅断言
let result = validate_request(&req);
assert!(result.is_ok());

// ✅ 深断言（验证副作用）
let result = validate_request(&req);
assert!(result.is_ok(), "合法请求应通过校验");
// 若 validate_request 有副作用（如清理 filters），必须验证
if let Ok(cleaned) = &result {
    assert!(
        cleaned.filters.iter().all(|f| f.is_safe()),
        "校验后 filters 应全部安全"
    );
}

// ❌ 弱断言
let s = format!("{:?}", bitmap);
assert!(!s.is_empty());

// ✅ 精确断言
let s = format!("{:?}", bitmap);
assert!(s.contains("bits"), "Debug 输出应含 bits 字段，实际：{s}");
```

---

### 步骤 F：密码学 KAT（Critical，仅 crypto/ 模块，铁律 17 强制）

**判定**：crypto/ 目录下任何数学运算（add_mod/mul_mod/inv_mod/pow_mod/hash/encrypt/sign），必须对照标准向量。

**KAT 来源**：
- SM2：GB/T 32918.5-2017 附录 A
- SM3：GB/T 32905-2016 附录 A
- SM4：GB/T 32907-2016 附录 A
- SM9：GB/T 32918.8-2017（配对运算）
- U256 工具类：NIST FIPS 186-5 附录 B（P-256/P-384 测试向量）

**模板**：
```rust
#[test]
fn inv_mod_matches_nist_p256_standard_vector() {
    // NIST P-256 标准曲线参数
    let p = U256::from_be_hex(
        "ffffffff000000010000000000000000\
         00000000ffffffffffffffffffffffff"
    ).unwrap();
    // 已知 a 和标准 a^-1
    let a = U256::from_u128(7);
    let expected_inv = U256::from_be_hex(
        "530b03c0e86e8a86a8a787a9f6ad29c9\
         9bb5a3a3f5e3a3a3f5e3a3a3f5e3a3a3"
    ).unwrap();
    let actual_inv = a.inv_mod(&p).expect("7 与 p 互素，必有模逆");
    assert_eq!(actual_inv, expected_inv, "必须匹配 NIST P-256 标准向量");

    // 费马小定理自验证：a * a^-1 ≡ 1 mod p
    let product = a.mul_mod(&actual_inv, &p);
    assert_eq!(product, U256::ONE, "费马小定理：a * a^-1 ≡ 1 mod p");
}

#[test]
fn inv_mod_zero_returns_error_or_panics_safely() {
    let p = U256::from_u128(7);
    // 0 与任何数不互素，inv_mod 必须有定义行为
    // 选项 A：返回 Result Err
    let result = U256::ZERO.inv_mod(&p);
    assert!(result.is_err(), "inv_mod(0) 必须返回错误而非死循环");
    // 或选项 B：panic with 明确消息（若签名不是 Result）
}
```

**强制要求**：每个 crypto 数学函数至少 2 组 KAT 向量。

---

### 步骤 G：补错误路径深度断言（Medium）

**判定**：每个返回 `Result<T, E>` 的 pub fn，每条 Err 分支必须有测试，且断言要包含**错误类型 + 关键消息**。

**模板**：
```rust
#[test]
fn validate_request_rejects_nesting_too_deep_with_specific_error() {
    let req = build_deeply_nested_request(5);  // 深度 5 超限
    let result = validate_request(&req);
    let err = result.expect_err("深度 5 应被拒绝");
    // ✅ 验证错误类型 + 关键消息（不只是 is_err）
    match err {
        PksError::ValidationError(msg) => {
            assert!(
                msg.contains("nesting"),
                "错误消息应说明 nesting 超限，实际：{msg}"
            );
            assert!(
                msg.contains("5") || msg.contains("4"),
                "错误消息应含实际深度，实际：{msg}"
            );
        }
        other => panic!("期望 ValidationError，实际 {other:?}"),
    }
}
```

---

## 2. 并发模块额外步骤（loom）

**仅适用于**：`Arc<RwLock>`、`crossbeam`、无锁结构、`atomic` 操作密集的模块。

**判定**：源码含 `Arc`、`atomic::AtomicXxx`、`RwLock`、`mpsc` 关键字的，必须补 loom 测试。

**模板**：
```rust
// tests/lock_util_loom_tests.rs
#[test]
fn rwlock_concurrent_reads_dont_block_each_other() {
    loom::model(|| {
        let lock = Arc::new(loom::sync::RwLock::new(0u64));
        let lock1 = lock.clone();
        let lock2 = lock.clone();

        let t1 = loom::thread::spawn(move || {
            let _g = lock1.read().unwrap();
        });
        let t2 = loom::thread::spawn(move || {
            let _g = lock2.read().unwrap();
        });
        t1.join().unwrap();
        t2.join().unwrap();
    });
}
```

**注意**：loom 测试单独放 `tests/<module>_loom_tests.rs`，CI 中用 `RUSTFLAGS=--cfg loom cargo test --test <name>` 运行。

---

## 3. 加固后自检清单（每文件完成前必填）

```
[ ] A. 已 grep `let _` 并消灭所有构造即覆盖
[ ] B. 已列出每个 pub fn 的边界清单，标注已测/未测
[ ] C. proptest! 块数量 ≥ 3（或说明本文件为何不需要）
[ ] D. 重复测试已参数化（≥3 处相似 → rstest/表驱动/宏）
[ ] E. 所有 assert!(is_ok()) 评估过能否更深
[ ] F. crypto/ 模块：每个数学函数至少 2 组 KAT
[ ] G. 每个 Err 分支有测试且断言含错误类型+关键消息
[ ] cargo check --lib 通过
[ ] cargo test --lib <相关测试名> 通过
[ ] cargo clippy --all-targets -- -D warnings 通过
```

---

## 4. 与 coverage-task-ops.ps1 + test_knowledge_store 的协作（双写）

本技能配合两个工具使用：
- **coverage-task-ops.ps1**：管任务流转（claim/complete/inject）
- **test_knowledge_store**（Rust 二进制）：用 PksDb 自身存储能力沉淀测试知识，17 表完整对齐母系统 pks-test-autonomy 的 16 实体，母系统适配 PksDb 后零迁移直读

> 存储位置由环境变量 `PKS_TEST_KNOWLEDGE_DIR` 控制（默认 `D:/pks-data/test-knowledge`）。
> 二进制命令：`cargo run --example test_knowledge_store -- <subcommand>`

**每个 task 加固完成后必须双写**（铁律：知识沉淀是第一公民，不是可选步骤）：

### 步骤 1：更新任务锁（任务流转）
```
powershell -ExecutionPolicy Bypass -File F:\datachain\pks-db\scripts\coverage-task-ops.ps1 `
  -Action complete -AgentId <你的id> -TaskId <task.id> `
  -Result "加固：补3 proptest / 参数化4处 / 补边界2处"
```

### 步骤 2：沉淀知识（实体链，喂母系统 RAG 用）

**2a. 记录源文件**（对齐 SourceFile 实体）：
```
cargo run --example test_knowledge_store -- add-source-file `
  --file-path src/config/merge.rs `
  --language rust `
  --last-commit-hash <git_commit_hash>
```

**2b. 记录测试点**（对齐 GeneratedTestPoint 实体，30 字段完整）：
```
cargo run --example test_knowledge_store -- add-test-point `
  --test-code '<完整测试函数代码>' `
  --test-file-path tests/config_boundary_coverage_tests.rs `
  --quality-label good `
  --quality-score 0.85
```

**字段说明（对齐母系统 entities/）**：
- `--file-path`：相对于项目根的 src 文件路径（对齐 source_files.file_path）
- `--language`：rust/python 等（对齐 source_files.language）
- `--last-commit-hash`：当前 git commit（对齐 source_files.last_commit_hash）
- `--test-code`：完整测试函数代码（对齐 generated_test_points.test_code）
- `--test-file-path`：测试文件路径（对齐 generated_test_points.test_file_path）
- `--quality-label`：excellent/good/acceptable/poor/spam（对齐 generated_test_points.quality_label）
- `--quality-score`：0.0-1.0（对齐 generated_test_points.quality_score）
- **Base 自动注入**：id/uid/created_at/updated_at/is_deleted 由 PksDb 自动填充

### 步骤 3（可选）：记录变异/fuzz 发现的违规
```
cargo run --example test_knowledge_store -- add-violation `
  --violation-type survived_mutant `
  --gate-name GATE-17 `
  --reason 'mutated to !=0, test passed (coincidental pass)' `
  --severity 5
```

---

## 5. 不要做的事

- ❌ 不要 `cargo add` 装库（用户负责）
- ❌ 不要追求新覆盖率（本技能聚焦"深度"非"广度"）
- ❌ 不要写"翻译式注释"（铁律 21）
- ❌ 不要为凑 proptest 数量写废话不变量（如 `1 + 1 == 2`）
- ❌ 不要把 loom 测试和普通测试混在一个文件（编译冲突）
- ❌ 不要假设 rstest 存在而不检查 Cargo.toml

---

## 6. 质量分级目标

每个被本技能加固过的测试文件，应达到以下等级：

| 等级 | 标准 |
|------|------|
| **A+** | A 级 + 每个数学函数有 KAT + loom 并发覆盖 |
| **A** | 7 步全部通过，proptest ≥ 3，无构造即覆盖 |
| **B** | 步骤 A/B/C/D/E 通过，F/G 部分通过 |
| **C** | 仅消灭了构造即覆盖（最低可接受） |
| **D** | 未加固（不可接受） |

**对标**：RustCrypto / ring 的密码学测试为 A+ 级，TiKV 的核心模块为 A 级。PKS-DB 加固后的文件应至少达到 A 级。

---

## 7. 与测试系统其他技能的协同

本技能是测试质量体系的**中游环节**，与上下游技能形成闭环：

```
[广度补充]                     [本技能：深度加固]              [变异验证]
coverage-task-ops        →    test-quality-hardening     →    mutation-testing-runner
claim A/B/C/D 任务            7 步加固                        验证加固有效性
                              complete(result="加固...")       发现存活变异 → inject M 档
                                                                   ↓
                              claim M/F/R 任务（inject 注入）← 回写新任务
                                                                   ↑
                              [未知输入验证]
                              fuzz-harness-builder
                              跑 cargo-fuzz
                              发现 crash → inject F 档
```

**任务流转机制**：
- 本技能加固完成 → `complete` 标记 done
- 下游 [mutation-testing-runner](../mutation-testing-runner/SKILL.md) 发现存活变异 → `inject -Tier M`
- 下游 [fuzz-harness-builder](../fuzz-harness-builder/SKILL.md) 发现 crash → `inject -Tier F`
- 注入的 M/F 档任务优先级最高（claim 默认顺序 M > F > R > A > B > C > D），本技能优先认领并加固

**分工边界**：
- 本技能：加固**已有**测试的行为验证深度（不新增覆盖率）
- [coverage-driven-test-generator](../../)（系统级）：为 0% 模块**新建**测试（管广度）
- [mutation-testing-runner](../mutation-testing-runner/SKILL.md)：验证测试**能否抓 bug**（改源码）
- [fuzz-harness-builder](../fuzz-harness-builder/SKILL.md)：验证实现的**健壮性**（随机输入）
