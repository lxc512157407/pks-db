# BATCH-134：用户管理 SQL 臂——CREATE/DROP/ALTER ROLE·USER → RoleRegistry 直连

> 2026-10-24。清偿 HANDOFF §三-6 用户管理 DDL 的角色生命周期面（BATCH-133
> 只做了认证面的静态凭证表）。用户指令："运行时用户管理 DDL……开始处理，
> 处理之前交叉验证是否属实、不要重复造轮子"。

## 一、交叉验证（不重复造轮子的盘点）

| 面 | 现状 | 结论 |
|---|---|---|
| `RoleRegistry` 管理面 | `pks-auth/src/rbac/registry.rs`：`create_role`（幂等+内置保护）/`drop_role`（内置保护）/`grant/revoke_permission`——**已完整** | 直接复用，零新存储 |
| GRANT/REVOKE SQL 臂 | `route.rs:356` `apply_sql_grant/revoke`（审计缺口 #7 补齐）——**已有** | 同款模式加臂 |
| `PksDb.role_registry()` | `db_api.rs:89` 已暴露 | 直取 |
| sqlparser 0.62 AST | `Statement::CreateRole{names,if_not_exists,login,password,...}` / `Statement::CreateUser{name,options:KeyValueOptions}` / `Statement::Drop{object_type: Role|User}` / `Statement::AlterRole{name,operation:RenameRole}` | 全部可解析（CREATE ROLE/USER 任何方言；**ALTER ROLE 仅 PG/MSSQL 方言**——parse/alter.rs:35 dialect_of! 门） |

## 二、实现（`route.rs` GRANT/REVOKE 臂后新增 4 臂 + 4 翻译函数）

- `CREATE ROLE name[, ...]`（含 IF NOT EXISTS，registry 幂等双保险）→ `create_role`。
- `CREATE USER name [PASSWORD = '...']` → 同落角色表（PG 语义 user = 带 LOGIN
  的 role；registry 无 login 概念，诚实登记）。PASSWORD 选项**接受但不落盘**
  （registry 无凭证校验面；pgwire 登录凭证走 `PgWireConfig.users` 静态表，
  registry 角色与 wire 凭证表的合流属用户管理立项）。
- `DROP ROLE/USER name[, ...]`：不存在且无 IF EXISTS → PG 风格
  `role "x" does not exist`；内置角色由 registry 拒删（fail-closed）。
- `ALTER ROLE name RENAME TO new`：drop+create 保权限搬移；不存在的角色报错；
  其它操作（ADD MEMBER 等）诚实拒绝。

## 三、方言边界（诚实登记）

sqlparser 的 `ALTER ROLE` 解析被 `dialect_of!(PostgreSqlDialect | MsSqlDialect)`
硬门（`parse/alter.rs:35`，按具体类型判定，PksDialect 自定义钩子不可达）——
**router 的 PksDialect→MySQL→Generic 方言链接不到 ALTER ROLE 文本**。
处置：测试用 PG 方言直探路由臂（AST→registry 翻译层与方言无关）+ registry
层 RENAME 保权限语义锁定；runner 面开放 ALTER ROLE 文本需 parse_sql 方言链
加臂（如 `PksDialect` 代理到 PG 的 parse_alter_role），登记为另案。

## 四、验证

`user_mgmt_ddl_tests` 3/3：生命周期（CREATE ROLE/USER + IF NOT EXISTS + GRANT
闭环 + 密码选项语法）/ DROP 语义（不存在报错 + IF EXISTS + USER 别名 + 内置
保护）/ RENAME 保权限 + 不存在报错 + 不支持操作拒绝。
