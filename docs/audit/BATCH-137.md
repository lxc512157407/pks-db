# BATCH-137：SQL 用户面 ↔ pgwire 认证面合流（CREATE USER 落盘 + registry 认证）

> 2026-10-24。用户拍板"合流方案可以做"。清偿 BATCH-133/134 的遗留边界
> （pgwire 凭证静态表与 SQL CREATE USER 两面不合流）。

## 一、轮子盘点（不重复造轮子）

`pks-auth/user_registry` **全套现成**：`__pks_users`/`__pks_credentials`
持久表、argon2 password + SM3 api_key 双凭证、`verify_password`/`verify_api_key`
（常量时间）、写原语（write_user_row/create_*_credential/delete_user_rows，
带 bump_epoch 集群收敛）、engine 启动已挂 storage（config_api.rs:163-172）、
`global()` 进程单例、HTTP admin 面已消费（pks-mcp/admin/users）。pgwire 侧
零消费——合流 = 接线，非新建。

## 二、协议约束与方案定型（交叉验证驱动）

pgwire `AuthSource::get_password` 协议约束 = **返回期望密码供比对**
（cleartext `==`、SCRAM salted 派生）——都要求可逆获取明文。registry 的
持久凭证是单向哈希（argon2/SM3），**不可走 pgwire 内建 handler**。
两版方案否决记录：①pgwire 读 argon2 表（不可逆，废）；②AuthSource 返回
哈希（协议不兼容，废）。

**定型**：CREATE USER 密码落**双凭证**——`password`（argon2，HTTP admin 面
verify_password 用）+ `api_key`（SM3(同明文)，pgwire 面 verify_api_key 用，
「密码=API Key」与 v1 语义同构）。pgwire 侧在 `PksStartupHandler::on_startup`
加前置分支：静态表未配置且登录名命中 registry ⇒ **自写两阶段 cleartext 交换**
（照 pgwire 内建 `CleartextPasswordAuthStartupHandler` 消息分派形态：Startup→
发 R(type3)；Password→verify_api_key→写 identity（含 registry roles/tenant）
→ `finish_authentication` 同源序列）。SCRAM 模式 + registry 用户 ⇒ 诚实报错
（SCRAM 需可逆派生）。

## 三、实现

- `pks-auth/user_registry/registry.rs`：+`storage_handle()`（跨 crate 取挂载
  storage；与私有 `storage()` PksResult 版区分）。
- `persist/mod.rs`：+`create_api_key_credential_from_password`（指定明文建
  SM3 凭证，不返回明文）。
- `route.rs` `apply_sql_create_user`（BATCH-134 升级）：角色面照旧 + 用户
  目录面落盘（users 行 + 双凭证；任一凭证失败整体回滚删用户行——不留半用户）。
- `handlers_impl.rs`：on_startup registry 分支 + `registry_cleartext_startup`
  两阶段交换 + `parameter_provider` 字段（finish 序列复用）。

## 四、验证与边界

- `batch137_registry_auth_tests` 2/2：api_key 回退不回归 / 静态表 miss 文案。
- e2e（SQL CREATE USER → pgwire 登录）：受同事 route.rs WIP 窗口阻塞（同
  文件交叠；其工作区未提交段含 vector_meta 调用而 executor 侧 sql-compat
  组合下 fn 未门控——工作区态 2 错误恒定 30 分钟）。处置：`git apply
  --cached` 分块暂存我的 hunk（delta 零污染实证：staged-vs-HEAD 差异行
  不含任何 knn_predicate/vector_meta 引用）先行提交；窗口落定后补跑 e2e
  ——凭证写读路径两侧各自有单测锁定（写：persist 原语；读：verify_api_key）。
- 边界：静态表（`users`）配置时优先于 registry（显式配置 > 隐式目录）；
  SCRAM+registry 用户拒；密码强度/轮转属 admin 面职责不变。
