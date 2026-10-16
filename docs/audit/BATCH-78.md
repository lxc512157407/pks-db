# BATCH-78 登记册（权限面：CREATE/DROP POLICY 语句桥全链路，2026-10-16）

- 编号说明：非语料批次；对象 = plan63 权限面收尾中"RLS 策略仅 API 注入、无 SQL 语句面"缺口（三连核查 2026-10-15 实锚：GRANT/REVOKE 已有 route.rs #7，`CREATE POLICY` 五处穷尽门全空——无提交/无代码/无 WIP/无专项测试/近 30 提交无相关）
- 改动面：3 新文件 + 15 接线修改（pks-auth 2 / pks-engine 11 / pks-datafusion 4）

## 一、实现分层（sqlparser 解析零工作量，工作全在语义桥）

| 层 | 文件 | 职责 |
|---|---|---|
| 存储层 | `crates/pks-auth/src/rls_policy.rs`（新） | `PolicyExpr` 谓词树（自建 IR，零 sqlparser 依赖）+ `SqlPolicyRegistry`（table→Vec\<SqlPolicyDef\>，parking_lot RwLock） |
| 强制点 | `crates/pks-engine/src/hooks/adapters/rls/sql_policy_gate.rs`（新） | `SqlPoliciesPredicate`（RowPredicate 适配，PERMISSIVE OR + deny-by-default）+ `SqlRlsGate`（表→策略→RlsPolicy） |
| 钩子改造 | `rls/rls_hook.rs` | 加 `sql_gate` 可选槽；`effective_policy(table)` 每判定先查注册表，无策略回退构造期静态策略（既有零成本路径不变） |
| 装配 | `db_drop.rs build_hook_registry` + 签名联动 3 处调用点 | `RlsHook::with_sql_policies` 挂 AuthzHook 之后（权限→RLS→归属闸门）；`PksDb.sql_policy_registry` 实例级字段直持同一 Arc（DDL 即时生效，无二级缓存防失效遗漏） |
| SQL 面 | `crates/pks-datafusion/src/router/route.rs` | `compile_policy_expr` 编译桥（sqlparser Expr→PolicyExpr）+ CREATE/DROP POLICY 分派臂（GRANT 臂后）+ DROP TABLE 级联清理策略 |
| 测试 | `crates/pks-datafusion/src/router/policy_tests.rs`（新 9 项）+ `sql_policy_gate.rs` 尾部（新 5 项） | router 直连面 + engine 钩子链 e2e（真实 task-local principal + before_gate/many 双闸门） |

## 二、语义钉死（全部测试实锚）

- **PERMISSIVE OR**：受众命中策略任一真即放行（`policy_registry_permissive_or_semantics`）
- **deny-by-default**：表有策略但主体无受众命中 → 拒（PG 语义；`deny_by_default_...`）
- **SQL 策略盖静态面**：注册表命中即盖过构造期 RlsPolicy（`sql_policy_overrides_static_allowall_...`）；无策略/DROP 后回退（`table_without_policy_...`/`drop_policy_restores_...`）
- **批量整批拒**：批量含他人行整批拒（事务原子性，`batch_gate_rejects_...`）
- **DDL 即时生效**：无 CompiledPolicyCache 二级缓存，CREATE/DROP POLICY 下一条 DML 即生效
- **DROP TABLE 级联**：清该表全部策略（防同名表重建幽灵策略复活，照 G-08 触发器同款）
- **支持面诚实限定**：USING 只认 `_pks_owner`/`current_user()`/`current_tenant()`/字面量、六比较、AND/OR/NOT、IS [NOT] NULL、裸 true/false——普通列在 RLS 闸门不可读（行数据未加载，架构事实），报错注明；`AS RESTRICTIVE`（AND 语义策略间记账未做）/`WITH CHECK`（写侧独立谓词未做，USING 已兼任写检查）/`TO CURRENT_USER` 等关键字面均显式报错并指引，**零静默放行**

## 三、验证（2026-10-16）

- `cargo check --lib` 零错误（两轮修：drop_policy 借用冲突；sqlparser 0.62 `Expr::Value(v)` 的 `v.value` 已是内层 `Value` 非 `ValueWithSpan`）
- policy_tests **9/9** + grant_revoke_tests 3/3 + df_enumop 3/3（sql-compat 门）
- engine e2e **5/5** + rls 全模块 **24/24** 零回归 + adapters 全量 **69/69**（distributed 门，`--test-threads=2`）

## 四、顺带修复的 pre-existing 编译错（两处，均非本批代码引入但拦路）

1. `router/df_enumop.rs:227`：`DataType::Utf8` 在 sqlparser 0.62 已移除 → `Text`（一行测试锚，曾拦住整个 sql-compat 测试二进制）
2. `Transaction` 加 `isolation_level` 字段（plan61 P1.1）未同步两个 mock：`rls/coverage_tests.rs` 与 `adapters/tests.rs` 各补 `isolation_level: Default::default()`（曾拦住 engine distributed 测试二进制）

## 五、边界与后续

- WITH CHECK 分离写侧谓词：USING 已兼任写检查（读侧可见即可写），PG 完整语义留后续批
- RESTRICTIVE AND 语义：需策略间交互记账，等真实需求再立项
- policy 持久化：当前注册表实例级内存态（与 GRANT 的 RoleRegistry 同水位；角色注册表有系统表写穿机制，policy 照同款落 `__pks_policies` 系统表是下一批自然延伸）
