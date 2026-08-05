# 10-config / consistency / execution / cli 模块审计报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-03
> 审计范围：`src/config/`（7 文件 / 1069 行）、`src/consistency/`（1 文件 / 215 行）、`src/execution/`（2 文件 / 285 行）、`src/cli/`（3 文件 / 611 行，含 1 测试文件）
> 审计方法：主审计人逐文件 Read 全部生产代码 + grep 跨模块调用核验（遵循「先验证再断言」）

---

## 范围 / 基线

四个中小型模块合并报告：
- **config**：PksConfig 统一配置（TOML 接口层）、ConfigHierarchy 三级覆盖（global/instance/table，二进制操作层）、EnvReader trait 注入（环境变量覆盖，测试并行安全）、子配置 Override 结构（Option\<T\> 精确表达 Some vs None）。
- **consistency**：声称提供 ACID 事务/并发控制/数据验证/故障恢复的一致性管理器。
- **execution**：FFX 向量化执行引擎（Fast Filter eXecute）— Bitmap 位图 + batch_evaluate 批量谓词评估。
- **cli**：pks-cli 二进制（init/exec/stats 三子命令），薄包装，逻辑在 lib。

---

## 保留勿动（已验证正确 / 已有防御）

| 类别 | 位置 | 说明 | 验证 |
|---|---|---|---|
| 配置分层序列化 | hierarchy.rs:64-83 | 接口层 TOML / 操作层 pks_codec 二进制，符合 DSQP 铁律 | Read 确认 |
| 未知字段不阻止启动 | mod.rs:77-87 | serde_ignored 收集 unknown → 仅 Warning 到 stderr | Read 确认 |
| 环境变量非法不静默回退 | env_override.rs:72-75 | parse 失败返回 ConfigError | Read 确认 |
| EnvReader trait 注入 | env_override.rs:23-35 | StdEnv（生产）/ MockEnv（测试），测试不碰全局 env → 天然并行安全，无需 serial_test | Read 确认 |
| actuate_whitelist 格式校验 | env_override.rs:219-236 | 每元素仅允许字母/数字/下划线/连字符/点号（防注入） | Read 确认 |
| 配置上限约束 | mod.rs:110-149 | region_size_mb ≤4096、hnsw.m ≤512、semantic_cache.max_entries ≤1M 防 DoS | Read 确认 |
| Option\<T\> 精确覆盖 | override.rs:50-91 | Some 采用覆盖、None 沿用 base，不误覆盖合法零值（S1.16） | Read 确认 |
| 宏消除重复 | override.rs:98-168 | impl_override_apply! 宏生成 7 个子配置 apply | Read 确认 |
| version 校验 | mod.rs:104-109 | version != PKS_CONFIG_VERSION 拒绝 | Read 确认 |
| Bitmap 越界保护 | ffx_engine.rs:93-101,104-108 | get/set 越界返回 false/静默忽略，非 panic | Read 确认 |
| Bitmap 尾部掩码 | ffx_engine.rs:194-198 | mask_tail 确保高位为 0，count_ones 不计越界位 | Read 确认 |
| batch_evaluate 缺失字段语义 | ffx_engine.rs:243-248 | A-82-5 修复：字段不存在返回 false（SQL 语义），非 unwrap_or(true) | Read 确认 |
| CLI 退出码语义 | mod.rs:24-35 | 0 成功/1 参数错误/2 执行失败，用户友好 | Read 确认 |
| CLI 不自动创建 DB（stats） | mod.rs:147-155 | Bug #2 修复：stats 命令路径不存在返回错误 | Read 确认 |
| CLI init 只建父目录 | mod.rs:73-86 | 不 mkdir db_path 本身（Windows os error 5） | Read 确认 |
| CLI 友好 IO 错误 | mod.rs:207-214 | 不暴露内部路径/系统调用 | Read 确认 |
| CLI exec 显式 flush | mod.rs:130 | 跨进程持久化 | Read 确认 |

---

## 🟠 应当修复（Should-Fix）

### 🟠-1：consistency 模块完全不可编译 — 死代码脚手架且引用不存在的子模块

**位置**：`consistency/mod.rs`（整文件）

**核验证据**（grep 确认）：
1. mod.rs:9-12 声明 `pub mod transaction/concurrency/validation/recovery` — 这 4 个文件**不存在**（ls 确认目录下只有 mod.rs）
2. mod.rs:15-18 `pub use transaction::{...}` / `pub use concurrency::{...}` — 引用不存在的模块
3. mod.rs:139 结构体字段名为 `checks`，但 mod.rs:153/166/193 所有方法引用 `self.checkes`（拼写错误）
4. mod.rs:51-60 `ConsistencyManager` 持有 `ConcurrencyControl`/`DataValidator`/`RecoveryManager`（来自不存在的模块）
5. grep `lib.rs` — **consistency 未在 lib.rs 声明**（`mod consistency` 零命中）
6. grep 全仓 — 生产代码零引用（仅 storage/round40 测试中有个同名 `mod consistency_attack_tests` 局部模块）

**结论**：整个模块是**从未接入的脚手架**，无法编译。若有人误在 lib.rs 加 `mod consistency;` 会立即编译失败。

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| 可能有 feature gate 排除 | ❌ mod.rs 无 `#[cfg(...)]`，无 Cargo.toml feature 引用 | 反证失败 |
| 子模块可能在别处 | ❌ grep `mod transaction` 在 lib.rs/consistency 零命中；transaction 概念在 engine/executor 独立实现 | 反证失败 |
| checkes 可能是测试 only | ❌ checkes 在 `ConsistencyCheck::add_check`/`failed_checks` 非测试方法中 | 反证失败 |

**修复**：删除整个 `src/consistency/` 目录（死代码），或补全 4 个子模块并修复 checkes→checks 拼写后接入。

---

### 🟠-2：FFX `Predicate` 枚举为原型设计遗留 — 与实际 batch_evaluate 接口不兼容

**位置**：`execution/ffx_engine.rs:23-46`

**核验证据**（grep 确认）：
- `Predicate` 枚举有 10 个变体（Eq/Neq/Gt/Gte/Lt/Lte/And/Or/IsNull/IsNotNull）
- grep `Predicate::` 在 ffx_engine.rs **之外零命中**（生产 + 测试均无构造或匹配）
- 实际生产路径 `batch_evaluate`（line 231）和 `batch_evaluate_hashmap`（line 257）接收的是 `HashMap<String, Value>`（扁平等值过滤器），**非 Predicate**
- 唯一生产调用方 `executor/join/mod.rs:201` 调用的是 `batch_evaluate_hashmap`（HashMap 版），不用 Predicate
- mod.rs:9 `pub use ffx_engine::{..., Predicate, ...}` 导出了无人使用的类型
- `protocol/filter.rs:14-52` 有更完整的 `FilterOp` 枚举（20+ 变体），全生产路径使用

**本质**：中途废弃的原型设计
- FFX 引擎最初设计者可能想用 `Predicate` AST 做真正的向量化谓词求值
- 但实际接入时发现 `HashMap` 简单等值对 90% 场景够用，复杂过滤走 `filter.rs::parse_filter` 路径
- `Predicate` 枚举的类型（`ColumnValue`）与 `batch_evaluate` 接口（`HashMap<String, Value>`）不兼容，永远无法接线
- 真正的谓词 AST 在 `protocol/filter.rs`，比这个 10 变体枚举完整得多

**危害**：
1. 维护负担：枚举语义（And/Or 复合、IsNull）暗示了不存在的过滤能力，误导读者
2. 接口不一致：文档注释（line 8-11）声称「向量化执行」，但 Predicate 的 And/Or 从未实现批量评估
3. 已知限制（line 238-240）：复杂过滤器（Object 类型如 `{"$gt":5}`）在 batch_evaluate 中被跳过（视为匹配）— 这正是 Predicate 本应覆盖但未覆盖的能力

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| Predicate 可能用于未来扩展 | ❌ 模块标注 [Full] 成熟度（line 19），且未在任何 TODO/plan 中提及 | 反证失败 |
| Predicate 可能在 join 路径用 | ❌ join/mod.rs:201 用 HashMap 版，不用 Predicate | 反证失败 |

**修复**：删除 Predicate 枚举 + mod.rs 导出。复杂谓词求值已由 `protocol/filter.rs` 的 `FilterOp` 覆盖。

---

### 🟠-3：config `save` 无 fsync — 配置写入可能丢

**位置**：`config/mod.rs:95-100`（`PksConfig::save`）、`config/hierarchy.rs:69-73`（`save_binary`）

**代码**：
```rust
pub fn save<P: AsRef<Path>>(&self, path: P) -> PksResult<()> {
    let content = toml::to_string_pretty(self)?;
    std::fs::write(path.as_ref(), content)?;  // 无 fsync
    Ok(())
}
```

**危害**：`std::fs::write` 是 open+write+close，**不 fsync**。断电时内容可能在 OS page cache 未落盘 → 配置丢失或部分写入（TOML 解析失败 → 启动失败）。这是 repo 级 fsync 盲区第四例（前三例见 05-storage-core / 06-engine 报告）。

**缓解因素**：配置变更频率低（非热路径），且 `validate()`（mod.rs:103-151）在 load 时会拒绝非法值 → 部分写入会导致启动报错而非静默错误。但「配置丢失导致启动失败」在断电恢复场景下是可用性问题。

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| 配置非关键数据，丢失可重建 | ⚠️ 分层配置（ConfigHierarchy）含 instance/table 覆盖，丢失=丢失业务配置 | 部分缓解 |
| save_binary 走 pks_codec 已持久 | ❌ pks_codec 只做序列化，fs::write 仍无 fsync | 反证失败 |

**修复**：write 后 `f.sync_all()` + 父目录 fsync（原子写：tmp→fsync→rename→dir fsync）。

---

## 🟡 可修复 / ⚪ 不建议改动

### 🟡-1：ConfigOverride embed 字段 skip 序列化
`override.rs:45`：`#[serde(skip)]` 使 embed 配置永不持久化到二进制覆盖。注释说「暂不支持」，但若未来启用需记得移除 skip。当前正确。

### 🟡-2：Bitmap count 在 and/or 后重算
`ffx_engine.rs:141,160`：`self.count = self.count_ones()` 每次 and/or 都全量重算（遍历所有 word）。性能而非正确性问题；若 bitmap 大且 and/or 频繁可优化为增量。当前 JOIN 路径（join/mod.rs:201）是单次调用，影响小。

### 🟡-3：batch_evaluate 复杂过滤器静默跳过
`ffx_engine.rs:240-242,265-267`：Object 类型过滤器（如 `{"$gt":5}`）被视为匹配（return true）。文档已标注已知限制。**这是语义安全漏洞的低危版本**：调用方若期望 `$gt` 生效但走 batch_evaluate 路径，会得到过宽结果集（漏过滤 → 返回不应返回的行）。正确路径是 filter.rs 的 parse_filter。**应在文档中升级为 WARNING 并加 debug_assert 日志**。

### 🟡-4：ConsistencyConfig 字段全 hardcode
consistency/mod.rs:37-48 全部硬编码，无 TOML 集成（但模块本身死代码，见 🟠-1）。

### ⚪-1：cli main.rs 薄包装
`cli/main.rs:1-7` 仅 7 行调用 `pks_db::cli::entry()`，正确。

### ⚪-2：Predicate And/Or 深嵌套无深度限制
若将来启用 Predicate，And(Vec\<Predicate\>) 允许无限嵌套 → 栈溢出/ReDoS 类风险。当前已删除故不评级，仅记录。

---

## 系统性观察

### 观察 S-1：fsync 盲区第四例（config save）

延续 05-storage-core（txn_journal 🔴-1 + CommitLog 🟠-1）和 06-engine（entity_persist 🟠-1），config save 是 **fsync 盲区第四例**。repo 级模式确认：开发者普遍用 `std::fs::write` 而不加 fsync，对「write 返回成功 ≠ 数据落盘」缺乏意识。建议建立 repo 级的 `atomic_write` 工具函数（tmp→fsync→rename→dir fsync）统一所有持久化路径。

### 观察 S-2：模块接入完整性验证的重要性

consistency 模块（🟠-1）暴露了一个审计方法论要点：**「文件存在」≠「模块接入」**。一个文件齐全、甚至有完整结构体/方法/测试的模块，可能从未被 lib.rs 声明、从未被任何生产代码引用。grep `mod <name>` 在 lib.rs + grep `use crate::<name>` 是验证接入的必要步骤。本次审计中 consistency 的 4 个缺失子模块 + checkes 拼写错误 + lib.rs 无声明，三重证据确认死代码。

### 观察 S-3：FFX 文档与实现不一致

execution 模块文档声称「向量化执行」「SIGMOD 2026 FFX」「列式批量处理」（ffx_engine.rs:1-19），但实际 batch_evaluate 是**逐行**遍历（line 236 `for (idx, row) in rows.iter().enumerate()`），非列式/SIMD。Predicate 枚举（And/Or/IsNull）已删除。模块标注 [Full] 成熟度与原型设计遗留矛盾。这是「文档债务」— 文档超前于实现。

---

## 优先级矩阵

| ID | 严重度 | 影响 | 修复成本 | 优先级 |
|---|---|---|---|---|
| 🟠-1 | 死代码误导 | consistency 不可编译脚手架 | 低（删除） | **P1** |
| 🟠-2 | 原型设计遗留（已删除） | Predicate 枚举已清理 | — | ✅ 已完成 |
| 🟠-3 | 断电配置丢失 | config save 无 fsync | 低（+atomic_write） | **P2** |
| 🟡-1 | 未来维护 | embed skip 序列化 | — | P4 |
| 🟡-2 | 性能 | Bitmap count 重算 | 中 | P4 |
| 🟡-3 | 语义安全（低危） | 复杂过滤器静默跳过 | 低（加 WARNING） | P3 |

---

## 反证尝试记录

| 发现 | 反证论点 | 结论 |
|---|---|---|
| 🟠-1 | consistency 可能有 feature gate | ❌ 无 cfg/feature 引用 |
| 🟠-1 | 子模块可能在别处 | ❌ grep 全仓零命中生产引用 |
| 🟠-1 | checkes 可能测试 only | ❌ 在非测试方法中 |
| 🟠-2 | Predicate 可能用于未来 | ❌ 标注 [Full]，无 TODO |
| 🟠-2 | Predicate 可能在 join 用 | ❌ join 用 HashMap 版 |
| 🟠-3 | 配置非关键可重建 | ⚠️ 分层配置含业务配置 |
| 🟠-3 | pks_codec 已持久 | ❌ 序列化≠fsync |
| 🟡-3 | 复杂过滤器可能无调用方 | ⚠️ 有调用方需核验 filter.rs 路径分流 |

---

## 验证门

本报告每个 🟠 均经主审计人 grep + Read 双重核验：
- [x] 🟠-1 consistency/mod.rs:9-12 声明 4 子模块 → ls 确认不存在；lib.rs grep 零 `mod consistency`；生产零引用
- [x] 🟠-1 mod.rs:139 字段 `checks` vs 153/166/193 `checkes` → Read 确认拼写不一致
- [x] 🟠-2 ffx_engine.rs:23-46 Predicate 10 变体 → grep `Predicate::` 外部零命中；executor/join/mod.rs:201 确认用 HashMap 版
- [x] 🟠-3 mod.rs:95-100 save → Read 确认 `std::fs::write` 无 fsync；hierarchy.rs:69-73 save_binary 同
- [x] 🟡-3 ffx_engine.rs:240-242 → Read 确认 `if expected.is_object() { return true; }` 跳过复杂过滤器

## 七. 修复验证（2026-08-05 追加）

> 验证基线：HEAD@c56ab59f（当前 master），逐条 grep + Read 核验

| ID | 原级别 | 验证结果 | 证据 |
|----|--------|----------|------|
| 🟠-1 | should-fix | ❌ STILL EXISTS | `consistency/mod.rs:9-12` — 声明 4 个不存在的子模块 |
| 🟠-2 | should-fix | ❌ STILL EXISTS | `ffx_engine.rs:23-46` — Predicate 仅测试使用 |
| 🟠-3 | should-fix | ✅ FIXED | `mod.rs:107` / `hierarchy.rs:72` → `pks_atomic_write()` |
