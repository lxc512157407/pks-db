# BATCH-127：mywire caching_sha2 full path 的 TLS 通道变体

> 2026-10-23。清偿 HANDOFF-2026-10-23 §三-4（「需拍板」项之一）。用户拍板
> （2026-10-23）："1,2,3,4 一起做不留活茬"——接受「TLS 通道内承载明文口令」
> 的变体语义（交接 §三-4 预案的技术路线）。

## 一、交叉验证（动手前）

| 面 | 检索 | 结果 |
|---|---|---|
| 现状 | `auth.rs:90` + `serve.rs:365,384` | fast path 已实现（SHA256 双阶段 XOR scramble，`verify_caching_sha2_fast`）；full path fail-closed 拒绝（非 32 字节形态按 fast 式裁决必败 → Access denied） |
| 可行性 | TLS 面 | `tls` feature 完整（rustls acceptor，BATCH-107 落地；`tls_e2e` 测试含自签证书握手全链）——变体只需认证分支 + TLS 标志位，无新协议面 |
| 交互方向 | mysql 协议 full path 时序 | 客户端 HandshakeResponse（caching_sha2 + scramble proof）→ fast 失败 → **服务端发** AuthMoreData(0x01 0x02)「perform full authentication」→ 客户端回 NULL 结尾明文口令（TLS 下官方允许明文，无 TLS 走 RSA-OAEP） |
| 兼容性 | 现有绿测试 | `mysql_async_tls_connect_and_query` 等全部走 fast 成功路径——变体只在 fast 失败后触发，纯增量零回归风险 |

## 二、实现

### 2.1 TLS 标志位（`serve.rs`）

`handle_auth_and_loop` 增 `over_tls: bool` 尾参（TLS 升级分支传 `true`，明文路径
传 `false`）——泛型 `S: MyWireStream` 无法自判通道形态，显式传参最诚实。

### 2.2 full path 分支（`serve.rs` 认证段）

fast 校验失败 **且** `over_tls` **且** 客户端声明 caching_sha2 **且** 已配 API Key
四条件全满足时：

1. 发 `AuthMoreData(0x01 0x02)`（协议原文 "perform full authentication"）；
2. 读应答，剥尾部 NUL；
3. `constant_time_eq`（新增，`auth.rs`：长度不等立即 false，内容异或不短路）
   与 API Key 比对。

**非 TLS 维持 fail-closed**（明文口令过明文线 = 降级，绝不做）；RSA-OAEP 裸通道
仍不做（需服务器 RSA 私钥面，另案）。

### 2.3 文档同步

`README.md:137`（边界列：full path 从「不做」改为「仅 TLS 通道变体」）、
`lib.rs` 头注释（:6 定位行 + :27 auth 模块行）、`auth.rs` full path 注记重写。

## 三、能力边界（诚实登记）

- **变体语义 = TLS 加密通道内承载明文口令**（官方协议在 TLS 下的标准形态），
  非 RSA-OAEP。安全前提 = TLS 配置正确（证书/版本由 `tls` feature 侧保证）。
- 触发条件是「fast 校验失败」：正常客户端在 fast 成功时永不见此分支；
  full path 是失败后的降级补救，不是首选路径。
- 明文口令以 NULL 结尾形态在 TLS 记录层内传输——服务端不落日志（错误消息
  只含用户名，与现状一致）。

## 四、验证

| 测试 | 覆盖 | 结果 |
|---|---|---|
| `tls_e2e::caching_sha2_full_path_over_tls_succeeds` | 端到端：SSLRequest→TLS 握手→caching_sha2+垃圾 proof→收 0x01 0x02→回 NULL 结尾明文→放行→COM_QUERY 可用 | 绿 |
| `tls_e2e::caching_sha2_full_path_without_tls_still_rejected` | 反向闸门：非 TLS 通道 fast 失败直接 Access denied（ERR 1045），绝无 0x01 0x02 | 绿 |
| mywire lib（`--features tls`） | 全量 | **56/56 绿** |
| mywire lib（默认 feature） | 全量 | **52/52 绿** |
| `mywire_real_driver_tests`（mysql_async 真驱动，TLS） | fast 路径回归（变体不触发） | 3/3 绿 |
| `cargo check -p pks-mywire`（双 feature） | 编译 | 绿 |
