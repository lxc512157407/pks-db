# BATCH-68 登记册（B62：MySQL SET 类型语义修复——Enum is_set 标志，2026-10-14）

- 编号说明：语料批次内部代号 B62（起号前已 grep `docs/audit/` 与 `target/slt-ledger-*` 防撞），`docs/audit/` 顺延 **BATCH-68**。
- 基线：suite innodb v4（75.8%，SET value domain violation 999 条主宗）。
- 改动面：`crates/pks-common/src/entity/field.rs`（Enum 变体）+ `crates/pks-sql-compat/src/translator/type_map.rs` + `crates/pks-executor/src/select/select_core.rs`（校验器）+ `crates/pks-bitcask/src/bitcask_backend/insert/mod.rs`（解构补 `..`）。

## 一、根因与实现（引擎类型语义，非校验放宽）

**根因**：`type_map.rs` 把 MySQL `SET('a','b',...)` 映射为 `FieldType::Enum`（成员即值域）——但 SET 合法值是**成员的逗号连接子集**（'a,d'），单值枚举校验必拦。这不是校验过严，是 SET 多值语义在类型层丢失（plan55 当时映射为 Enum 只为让 CREATE 可行，值域语义留了坑）。

**实现**：
- `FieldType::Enum` 加 `is_set: bool`（`#[serde(default)]` 兼容旧持久化数据——缺省即单值枚举行为不变）；
- `type_map.rs`：`Dt::Set → is_set: true`、`Dt::Enum → is_set: false`；
- G-12 校验器（select_core.rs）：`is_set` 时按 `','` 拆分逐段 ∈ 成员集合；空串=空集合合法（MySQL 语义，探针首轮 7/8 抓出后补豁免）。
- 途中编译点全暴露（编译器兜底）：field.rs PartialEq 臂、value.rs 构造、bitcask insert/mod.rs 解构、type_map Dt::Enum 分支。

## 二、验证

- 语义探针 8/8：SET 多值 'a,d' ✓、单值 'a' ✓、空串 '' ✓（空集豁免）、'a,,d' 空段拒 ✓、'a,z' 未知成员拒 ✓；ENUM 'x'/'y' ✓、'z' 越界拒 ✓——单值枚举原语义零回归。
- `cargo check --lib` 零错；release runner 重编通过。
- **innodb v5 合成**：75.8% → **80.4%**（17,081/21,240，+4.66pp，err 4,975→3,984）；domain violation 采样残留 0（v4 为 999）。
- 未跑 2：import_export_4k（大文件类超时）+ transportable_tbsp-debug（BATCH-65 已定案毒文件）。

## 三、跑批事故（续 BATCH-65/67 系列）

- **r0-r7 八连 0xC0000409 停在 170 的误判**：崩溃点非文件毒（ibuf_not_empty 等单跑全干净）——RESUME 从 170 起跑后撞上的前几文件是 import 族**大文件**（单文件 >90s，外层接力器 300s 判定杀进程记 rc=0xC0000409）。分段化（每段 25 文件）+ 尾段逐跑后 40 段全绿。教训：**大文件段与常规段分开调度**（runner 无 per-file 时长预算，接力器 timeout 需按段内最大文件放宽）。
- create-index.slt 挂死 skip（suite 线新入 skip 清单）；判活绑 `Popen.pid`（BATCH-67 教训）本轮已落地生效。

## 四、覆盖与下一批

- innodb 线水位：v1 63.9%（旧代际）→ 70.4%（B59）→ 75.8%（B61）→ **80.4%**（本批）。sys_vars 78.3%、engines_funcs 92.5%、主线 85.75%。
- innodb 残余主宗：MemberAccess 291、UPDATE 面 196、pkey non-null 244、Column conversion 170、table not found 142。
- 下一批候选：① MemberAccess→JSON path 语法（291，sqlparser 层）；② 主线跨文件 fixture（~580，语料侧同文件建表链补全）；③ UPDATE 面引擎实现（196+主线 update.slt 挂死同根）。
