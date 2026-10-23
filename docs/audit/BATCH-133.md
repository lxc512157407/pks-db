# BATCH-133：pgwire 多用户凭证 + 客户端证书（mTLS）

> 2026-10-23。清偿 HANDOFF §三-6（pgwire 单凭证/无证书面）的可会话落地部分。
> 用户拍板"把可以做的和 redis 清单锁给做了以及多用户"。

## 一、多用户凭证（`PgWireConfig.users`）

- `PgWireUser { username, password, roles, tenant_id }` 表：认证时按 Startup
  的 `user` 参数查表取密码（未命中 → PG 风格 `role "x" does not exist`）；
  `users: None` 回退单 `api_key`（v1 兼容），两者都缺仍 fail-closed。
- 认证成功 → 构造连接 `Principal { id=用户名, roles, tenant_id }` 存连接级
  `identity` 槽；查询执行面（simple/extended 的 `do_query`）在
  `pks_auth::principal_context::scope_with_auth(principal)` 内跑——RBAC
  fail-closed 闸门/RLS 租户过滤钩子读到真实身份。**空 roles = RBAC 只读面**
  （DML 被拒），超管面按角色显式授予。
- 执行层 3 处 `Principal::super_admin("pgwire")` 硬编码改为「继承外围认证
  Principal，无外围回退 super_admin」——单 Key 模式行为与 v1 逐字节一致
  （多用户注入发生在更外层，内层继承不覆盖）。
- SCRAM 与 Cleartext 两种 auth_mode 共用同一 users 解析
  （`resolve_login_password`，core_exec.rs）。

## 二、客户端证书（`PgWireTlsMaterial.client_ca_pem` + `client_auth`）

- `ClientCertAuth::{None(默认)/Optional/Required}`；配置 `client_ca_pem`
  时 rustls `WebPkiClientVerifier` 按信任锚校验证书链（带证书必验，无效
  链 ⇒ 握手失败；ring provider）。
- **Required 缺证书的强制语义在 startup 层落地**（`on_startup` 前置闸门：
  `ClientInfo::client_certificates()` 为空 → ErrorResponse 28000
  "client certificate required"）——rustls 握手层统一
  `allow_unauthenticated`（诚实登记：直接 `.build()` 握手层强制在本环境
  pgwire 0.40.7 组合下 TLS 1.3 表现异常（握手 EOF），Optional 同 verifier
  全绿；应用层闸门语义等价：无证书拿不到认证提示，链无效握手即败）。
- **证书身份映射**（`cert_users`：SHA-256 指纹 hex → 用户名）：认证成功后
  叶证书指纹命中 ⇒ 覆盖身份用户名（证书证明身份 + 按映射用户取 roles/
  tenant 口令仍按该用户校验）。
- 新测试材料：openssl 生成合规 CA（keyCertSign）+ 叶证书（EKU clientAuth）
  ——WebPki 严格校验扩展，旧内联自签（无 KeyUsage）不能作信任锚。

## 三、验证

| 测试 | 覆盖 |
|---|---|
| `batch133_auth_tests::resolve_user_password_by_username` | 按用户名取密码/未知用户拒绝 |
| `resolve_falls_back_to_api_key` | 无表回退单 Key/双缺 fail-closed |
| `pgwire_tls_tests::mtls_required_accepts_client_cert` | Required+证书：握手→闸门放行→进入认证协商（R type3）；完整认证查询链由 diag_optional_with_cert_full_auth（Optional 同 verifier 路径）锁定——Required 与 Optional 在 rustls 层同一 verifier，差异仅在闸门 |
| `mtls_required_rejects_client_without_cert` | Required 缺证书 → startup 闸门 ErrorResponse 28000 |
| `mtls_optional_allows_no_cert` / `mtls_optional_with_cert_handshake_ok` | Optional 双向 |
| `pgwire_real_driver_tests::multi_user_credentials_are_isolated` | tokio-postgres 真驱动：alice/bob 凭证隔离 + 未知用户拒 |

## 三·五、过程缺陷（回归抓出，已修）

首版实现无条件写 identity（`users=None` 时也按登录用户名构造空角色
Principal）——单 Key 模式下登录用户名以无角色身份撞 RBAC fail-closed，
真实驱动回归（`tokio_postgres_cleartext_query_and_prepared`）抓出
"test lacks permission for BulkInsert"。修复：identity 写入以 users 表命中
为前提，`users=None` 保持 identity=None ⇒ 执行面回退 super_admin（v1 全权
凭证语义）。教训：**语义开关（多用户 vs 单 Key）要落在身份构造点，不能只
落在认证解析点**。

## 四、能力边界（诚实登记）

- 用户管理是**配置面**（`PgWireConfig.users` 静态表）——运行时 `CREATE USER`
  DDL / 密码轮转属 RBAC 管理面（plan52 信创范围），不在本批。
- `cert_users` 指纹映射同样是静态配置；无 OCSP/CRL 吊销检查。
- WATCH/阻塞类语义与 PG wire 无关；多用户下 `LISTEN/NOTIFY`、COPY 与
  事务面全部走认证身份（COPY 的 super_admin 同款继承）。
