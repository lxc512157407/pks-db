# BATCH-107：wire 四修——PG SCRAM-SHA-256 + TLS / MySQL 真 prepared（AST 参数化）/ RESP3 HELLO / MySQL wire TLS

> 2026-10-21 凌晨。用户拍板"把这三个都修了：有不可用比没有更可怕"。
> 三个生态直连面的最大可用性阻塞各修一刀，全部带端到端/语义级测试。
> 同日追加第四刀：mywire TLS（SSLRequest 升级）——见 §七。

## 一、PG：SCRAM-SHA-256 认证 + TLS（生产评审两大单点阻塞）

**SCRAM**（pgwire 0.40 内建 `ScramAuth` + `SASLAuthStartupHandler`）：

- `PgWireConfig.auth_mode: PgWireAuthMode`（Cleartext 默认 / ScramSha256）；
  `PgWireAuthMode`/`PgWireTlsMaterial` 从 lib.rs re-export。
- **pgwire 约定挖掘**（三次实测红才定位）：`AuthSource::get_password` 返回的
  `Password.password()` 必须是**已派生的 salted password**（Hi(key, salt,
  iters)），salt 字段进 server-first——框架注释"hashing in your AuthSource"。
  实现 `PksAuthSource`（SCRAM：salt=SHA256(key)[..16] 稳定派生，password=
  Hi(key, salt, 4096)）与 `PksCleartextAuthSource`（v1 明文比对）分离。
- **RPIT 单型约束**：`startup_handler() -> Arc<impl StartupHandler>` 不允许
  按配置分支返回两种具体类型，且 trait 非 dyn 兼容——新增 `PksStartupHandler`
  包装（cleartext/scram 两字段，on_startup 按 mode 分发）。
- 端到端测试 `tests/pgwire_scram_tests.rs`：**裸协议客户端手写 RFC 5802 全
  算法**（Hi/HMAC/proof/base64，sha2-only）——与 pgwire 的 ring 实现互为
  独立实现，实现错则测试红。2/2：全握手（SASL→server-first→client-final→
  SASLFinal→AuthOk→ParameterStatus×6→BackendKeyData→ReadyForQuery→SELECT 1
  CommandComplete）+ 错密码拒绝。

**TLS**（`tls` feature：tokio-rustls/rustls-pemfile/rustls 0.23）：

- `PgWireConfig.tls: Option<PgWireTlsMaterial>`（cert/key PEM 路径）；
  serve_listener 启动时装配 `TlsAcceptor` 传入 `process_socket`（pgwire
  内建 SSLRequest 协商）。无 cert 时 cleartext+无 TLS 打警告。
- `pgwire-server` bin：`--scram` / `--tls-cert a.pem --tls-key b.pem`
  旗标 + 启动横幅（认证模式/TLS 状态）。
- 注意：PG 侧 TLS 端到端单测已在本文件 §八 补齐（内联自签证书）；
  SCRAM 无 TLS 也可用（密码仍不上线——SCRAM 本身防窃听重放）。

## 二、MySQL：真 prepared（AST 层占位符替换）

**此前**：COM_STMT_EXECUTE 把绑定值文本插值进 SQL（`?` 顺序替换）——注入
面靠扫描状态机正确性；**int 绑定值变 `'5'` 引号串**（数值比较/算术语义
偏移，真 MySQL prepared 是类型化参数）。

**修法** `substitute_stmt_placeholders`（exec.rs）：sqlparser 把 MySQL `?`
解析为 `Value::Placeholder("?")`，EXECUTE 时 `VisitorMut` 遍历 AST 按出现
序替换——Int/Float→裸 Number 字面量（类型保真）、NULL→Null、Bytes/DateTime
→SingleQuotedString（AST String 节点，语句结构不可被值改写）、非常规浮点
形态→CAST('..' AS DOUBLE)。与 pgwire 侧 route.rs 的 `substitute_placeholders`
（$N 命名占位）同构。文本插值函数降为测试参照（`#[cfg(test)]`，生产不再
调用——保留仅为文本插值语义的历史对照，不进产物）。

5 单测：int 裸数字 / 字符串转义（值含引号不破结构）/ NULL / 字面量内 `?`
不被替换（AST 语义天然区分，强于文本扫描）/ 计数不匹配报错。mywire 全
lib 44/44 无回归。

## 三、RESP：RESP3 协议 + HELLO 握手

**此前**：RESP2 only——新客户端先发 `HELLO 3` 直接 unknown command。

**修法**：

- `Reply` 扩展帧型：Map/Set/Double/Boolean/Nil/Verbatim/BigNumber——
  `encode_proto(Protocol)` 按 RESP3 专属帧（`%`/`~`/`,`/`#t`/`_`/`=`/`(`）
  编码，**RESP2 下官方降级**（Map→平铺 Array、Double→Bulk、Boolean→:0/:1、
  Nil→$-1）。
- `Protocol` 枚举 + `write_replies(..., proto)` 协议感知批写；
  `connection_loop` per-connection 协议状态。
- `HELLO`：无参→服务器信息（Map 帧）协议不变；`HELLO 3`→切 RESP3（后续
  命令立即按新帧型编码）；`HELLO 2`→回退；坏版本→NOPROTO；内嵌 AUTH→
  拒绝（走既有 AUTH 面）。
- 不变的边界（诚实登记）：Streams/Lua/阻塞命令/client-side caching 仍是
  不做面（lib.rs ❌ 清单未变）——RESP3 只是协议编码层。

测试：codec resp3_tests 3 条（Map 双协议/Set/Double/Boolean/Nil/BigNumber/
Verbatim）+ serve hello_tests 4 条（HELLO3 切换/无参保持/99 拒绝/AUTH 拒绝）。
resp 全 lib **186/186**。

## 四、验证总表

| 面 | 测试 | 结果 |
|---|---|---|
| PG SCRAM | pgwire_scram_tests（裸协议 RFC 5802 客户端） | **2/2** |
| PG 既有 | pgwire_smoke | 4/4 无回归 |
| MySQL prepared | mywire stmt_placeholder_tests | **5/5** |
| MySQL wire TLS | mywire serve_tests::tls_e2e（SSLRequest→'S'→rustls 握手→auth→SELECT） | **2/2** |
| MySQL 既有 | mywire lib（无 tls feature 45；`--features tls` 47） | **45/45 · 47/47** |
| RESP3 | resp lib（含 resp3 3 + hello 4 新增） | **186/186** |
| 编译门 | cargo check --lib --features pg-wire-tls | 0 error |
| 编译门 | cargo check -p pks-mywire --all-targets（±tls） | 0 error |

## 五、改动清单

- `crates/pks-pgwire/`：Cargo.toml（tls feature + rustls 依赖 + sha2）；
  serve.rs（auth_mode/tls 配置 + TlsAcceptor 装配 + build_tls_acceptor）；
  handlers/core_exec.rs（PksAuthSource salted 派生 + PksCleartextAuthSource
  分离 + SCRAM_ITERATIONS）；handlers/handlers_impl.rs（PksStartupHandler
  包装 + with_auth_mode）；lib.rs（re-export）。
- `src/bin/pgwire-server.rs`：--scram/--tls-cert/--tls-key 旗标。
- 根 Cargo.toml：`pg-wire-tls` feature 转发。
- `tests/pgwire_scram_tests.rs`（新）：SCRAM 端到端。
- `crates/pks-mywire/src/exec.rs`：substitute_stmt_placeholders + SubstQ
  visitor + quote_param_typed + 5 单测；serve.rs EXECUTE 切换主路径。
- `crates/pks-resp/src/codec.rs`：Reply 扩展帧型 + Protocol + encode_proto
  + write_replies(w, replies, proto) + resp3_tests；serve.rs：HELLO 拦截 +
  per-connection proto + hello_reply/HelloOutcome + hello_tests。
- `crates/pks-mywire/`（§七）：Cargo.toml（`tls` feature + rustls 四依赖）；
  serve.rs（MyWireStream + MyWireTlsMaterial + tls 配置 + build_tls_acceptor
  + handle_conn_inner/handle_auth_and_loop 拆分 + SSLRequest 升级）；
  main.rs（PKS_MYWIRE_TLS_CERT/KEY）；serve_tests.rs（tls_e2e 2 条 +
  SSLRequest 拒绝 1 条 + 协议原语泛型化）。

## 六、教训

1. **框架约定的"隐义"必须实测三轮**：pgwire AuthSource 的 salted-password
   约定藏在注释一句，第一版返回明文→盐缺失 panic，第二版返回明文+盐→
   proof 恒错。测试客户端独立实现算法（非调用被测代码）才把约定逼出来。
2. **RPIT trait 方法不能按配置返回不同具体类型**：`Arc<impl StartupHandler>`
   + 非 dyn 兼容 = 必须包装类型分发；存 `Arc<dyn>` 字段同样不行。
3. **测试客户端的协议细节坑**：SCRAM 消息逗号后不能有空格（协议无空格）；
   PG Query 帧体是 CString 要尾 NUL；认证完成帧序是 S*6 K Z 而非只有
   AuthOk——三个坑都是"实现对了测试错"，靠逐帧打 tag 定位。
4. **JS 写 Rust 源码的转义陷阱**：`\r\n` 经 node 字符串写入会变真实 CR
   字节破坏源码——批量改写 Rust 用 Edit 工具或 heredoc+'RSEOF'，别用
   node 内嵌转义。

## 七、追加：mywire TLS（SSLRequest 升级，同日）

**此前**：SSLRequest 分支收到 CLIENT_SSL 直接回 ERR 1043「TLS not supported
by this endpoint (terminate TLS at deployment layer)」——MySQL 客户端
`--ssl-mode=REQUIRED` 连不上，生产部署只能靠反代终结。

**修法**（与 pgwire/tls 同栈同 provider）：

> ⚠️ **BATCH-111 协议纠偏**：本节的"SSLRequest → 裸 `'S'` 应答"是**错的**
> （PG SSLRequest 语义误植；MySQL 的 SSLRequest 没有任何应答字节）。真实
> 驱动 mysql_async 发完 32 字节直接开始 TLS，读到的 `'S'` 被当成 ServerHello
> 首字节报 InvalidContentType。BATCH-111 已删除应答字节并改为精确读边界；
> 下方描述保留作纠偏记录（代码以 BATCH-111 为准）。

- `MyWireConfig.tls: Option<MyWireTlsMaterial>`（cert/key PEM 路径）；serve
  启动时装配一次 `TlsAcceptor`，所有连接 clone 共享（PEM 不按连接重解析）。
  配置了但 feature 关 → 启动期 `io::Error` fail-fast（不静默明文）。
- SSLRequest（32B 能力前缀含 CLIENT_SSL）→ **无应答字节**（BATCH-111 纠正）
  → `acceptor.accept(sock)` TLS 握手 → 加密通道内读客户端重发的
  HandshakeResponse（seq=2）→ 进认证 + 命令循环。服务端能力位按配置动态
  宣告 `CLIENT_SSL`（BATCH-111：真实客户端升级前检查，不宣告即拒绝）。
- **IO 泛型化**：`MyWireStream`（AsyncRead+AsyncWrite+Unpin 空 trait）+
   blanket impl；`read_packet`/`write_one`/`handle_query`/`handle_stmt_prepare`
  与新增 `handle_auth_and_loop<S>` 全部泛型化——明文 `TcpStream` 与
  `TlsStream<TcpStream>` 共用同一条认证/命令循环，零复制。
- feature off 时用 `TlsAcceptorPlaceholder` 占位类型保持
  `handle_conn_inner` 单一签名（`cfg` 只切 SSLRequest 分支内的升级块）。
- bin `pks-mywire`：`PKS_MYWIRE_TLS_CERT` / `PKS_MYWIRE_TLS_KEY`（成对，
  只给一个直接退出）。

**测试**（`serve_tests::tls_e2e`，`#[cfg(feature = "tls")]`）：

- `ssl_request_upgrades_to_tls_then_auth_and_query`：内联自签 ECDSA P-256
  证书（CN/SAN localhost，100 年）+ 客户端 NoVerify 校验器（仍执行 TLS
  1.2/1.3 签名验证）——SSLRequest → 握手（无应答字节，BATCH-111 纠正）→
  HandshakeResponse(seq=2) → 认证 OK → `SELECT 1` 行值 = `1`。
- `invalid_tls_material_fails_fast`：证书路径不存在 → serve_listener 返回
  Err（不回落明文）。
- `ssl_request_without_tls_is_rejected`（两种 feature 组合都跑）：未配置
  TLS 时 SSLRequest 必须回 ERR 1043，不静默明文继续。

**已知边界**：不支持客户端证书（单向 TLS）；caching_sha2 full path 仍
fail-closed（与 TLS 无关，见 §二一期边界）。

## 八、追补：PG TLS 端到端（2026-10-21 晚）

**此前**：PG TLS 只有编译面与配置装配（§一），没有端到端证据——"能编译"
不等于"客户端真能经 TLS 完成认证"。

**测试**（`crates/pks-pgwire/tests/pgwire_tls_tests.rs`，`#[cfg(feature = "tls")]`）：

- `tls_upgrade_then_auth_and_simple_query`：PostgreSQL SSLRequest（8 字节，
  code=80877103）→ 服务端单字节 `'S'` → 客户端 rustls 握手（内联自签
  ECDSA P-256 证书 + NoVerify 校验器，仍执行 TLS1.2/1.3 签名验证）→
  加密通道内 StartupMessage → cleartext 认证（AuthOk）→ ReadyForQuery →
  simple query `SELECT 1` 到 CommandComplete。
- `ssl_request_without_tls_gets_n`：未配置 TLS 时 SSLRequest 回 `'N'`
  （PG 标准行为，不挂起、不静默升级）。

**结果**：2/2 通过（`cargo test -p pks-pgwire --features tls --test pgwire_tls_tests`）。

至此三个 wire 面的 TLS 全部有端到端证据：PG（§八）、MySQL（§七）；
RESP 协议本身无 TLS 握手（Redis 惯例为反代/部署层终结，非协议面缺口）。
