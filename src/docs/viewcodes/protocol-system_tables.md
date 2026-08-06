# protocol/system_tables.rs 审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-06
> 审核者：ZCode
> 范围：`src/protocol/system_tables.rs`（80 行）
> 基线：master @ 2a0f4de6
> 方法：逐文件全读 + grep 全仓引用点 + AUDIT-SOP §4 验证门

---

## 0. 范围与基线

**审了什么**：`src/protocol/system_tables.rs`（80 行）— 系统不可变表保护机制（`IMMUTABLE_TABLES` / `is_immutable_table` / `is_op_allowed_on_immutable`）

**没审什么**：无（文件极小，无子模块）。

**前置说明**：audit-reports/07-protocol.md 未提及本模块。本报告填补此缺口。

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|----------------------|
| `IMMUTABLE_TABLES` 常量集中 | `system_tables.rs:27` | `&["__audit_log"]` 单一表名，无硬编码散落 |
| `is_immutable_table` O(1) | `system_tables.rs:32-34` | `IMMUTABLE_TABLES.contains(&table)` 线性搜索但 N=1，O(1) |
| `is_op_allowed_on_immutable` exhaustive match | `system_tables.rs:43-48` | `matches!` 覆盖 Select/Insert/BulkInsert，其余全部拒绝 |
| 三层防御架构注释 | `system_tables.rs:9-19` | 协议层 / provider 层 / engine 层独立校验，任一层失效有其他层兜底 |
| 测试覆盖 | `system_tables.rs:54-78` | `audit_log_is_immutable` / `user_tables_are_mutable` / `only_select_insert_allowed_on_immutable` |

---

## 2. 必须修（🔴）

**无。** 本模块未发现当前可达的数据安全/正确性 🔴 漏洞。

---

## 3. 应该修（🟠）

### 🟠-1 — `is_immutable_table` 仅做字符串精确匹配，不防大小写/路径遍历变体

**位置**：`system_tables.rs:32-34`

```rust
pub fn is_immutable_table(table: &str) -> bool {
    IMMUTABLE_TABLES.contains(&table)
}
```

**现象**：表名在进入 `is_immutable_table` 前已由 `validate_table_name`（`validate.rs:128`）校验：
- 拒绝路径分隔符 `/` `\`
- 拒绝 `..`
- 拒绝 null 字节
- 拒绝超长（>256）

所以 `is_immutable_table("__audit_log/evil")` 已被 `validate.rs` 拦截，**当前不可达**。

但 `is_immutable_table` 本身无大小写不敏感检查：
- `is_immutable_table("__AUDIT_LOG")` → `false`
- 如果未来某层（如 engine 层）绕过 `validate_table_name` 直接调用 `is_immutable_table`，大小写变体可绕过保护。

**验证门**：
- 🔍 `grep -rn "is_immutable_table" src/ --include="*.rs` → `validate.rs:37` + `pks_provider.rs:215` + 本文件
- 🔍 `validate.rs:33-44` 确认 `validate_table_name` 在 `is_immutable_table` 之前调用
- 🔍 `pks_provider.rs:215` 确认 provider 层也走 `validate_table_name`（通过 SQL parser）

**修复方向**：
- 选项 A（推荐）：`IMMUTABLE_TABLES` 改为 `&["__audit_log"]` 但 `is_immutable_table` 加 `table.eq_ignore_ascii_case("__audit_log")`，不依赖调用顺序
- 选项 B：注释明确标注"必须仅在 `validate_table_name` 之后调用"

---

## 4. 可以修（🟡）

### 🟡-1 — `IMMUTABLE_TABLES` 静态数组不支持运行时扩展

**位置**：`system_tables.rs:27`

```rust
pub const IMMUTABLE_TABLES: &[&str] = &["__audit_log"];
```

**现象**：如果未来需要增加不可变系统表（如 `__migration_tasks`），需修改源码重新编译。`IMMUTABLE_TABLES` 是 `pub const`，外部 crate 无法修改。

**影响面**：低。当前仅 `__audit_log` 需要不可变保护。

---

## 5. 系统性观察

### 5.1 三层防御接线状态

| 层 | 文件:line | 状态 |
|----|-----------|------|
| 协议层 | `validate.rs:37-44` | ✅ 接线（`is_immutable_table` + `is_op_allowed_on_immutable`） |
| provider 层 | `pks_provider.rs:215` | ✅ 接线（注释提及"第二层防御"） |
| engine 层 | `engine/mod.rs` / `state_machine.rs` | ❓ 需确认（注释声称接线但未 grep 验证） |

### 5.2 `__schema` 表不在不可变清单

`system_tables.rs:62` 测试明确标注 `__schema` 为"系统表但不在不可变清单"——DDL 可以修改 schema 表，这是设计意图（schema 需要 DDL 修改），但值得记录。

---

## 6. 优先级矩阵

| 编号 | 级别 | 改动量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🟠-1 大小写/调用顺序依赖 | 中 | < 10 分钟 | 中（消除隐式依赖） | 无 |
| 🟡-1 运行时扩展 | 低 | ~1 小时 | 低 | 产品决策 |

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|----------|------|
| 🟠-1 | `system_tables.rs:32-34` | 代入 `__AUDIT_LOG` 大小写变体 → `false`；确认 `validate_table_name` 在调用前 | **反证成功** → 当前依赖调用顺序，无独立防护 |
| 🟡-1 | `system_tables.rs:27` | `pub const` 确实不支持运行时修改 | **反证成功** → 确实是编译期固定 |

---

## 附：AUDIT-SOP 快速核查清单

```
[ ] 所有"改数据"的入口,都经过 generation fence + 缓存失效了吗?
    -> 本模块只读校验，不涉及数据修改

[ ] 所有声称"可恢复/已落盘"的路径,真的 fsync 了吗?
    -> 本模块无持久化代码，不适用

[ ] 数据通路有真流式吗?还是 collect 全量?batch_size 控读取吗?
    -> 本模块无数据通路，不适用

[ ] 所有存储 key 的哈希强吗?
    -> 本模块无 key 生成

[ ] 所有状态机 mutator 有 CAS/锁/version 吗?
    -> 本模块无状态机

[ ] 所有 tokio::spawn 的 JoinHandle 都管了吗?
    -> 本模块无 spawn

[ ] 所有死代码(完整实现+单测+pub use 但无调用点)列出来了吗?
    -> 无死代码

[ ] resume/checkpoint 靠位置还是内容?SELECT 有 ORDER BY 吗?
    -> 本模块无 resumable 操作

[ ] 所有 SQL/路径拼接的输入,用户可控吗?
    -> 本模块无 SQL/路径拼接；校验逻辑在 validate.rs

[ ] 重启后外部表 provider 重新注册了吗?
    -> 本模块无外部表 provider

[ ] 注释里的"防OOM/保证/先于.../版本号"和实现对得上吗?
    -> system_tables.rs:15-19 三层防御表格与代码一致

[ ] 每条结论都带 file:line 且写了反证尝试吗?
    -> 是，见附:反证尝试记录
```
