# BATCH-107：wire 三修——PG SCRAM-SHA-256 + TLS / MySQL 真 prepared（AST 参数化）/ RESP3 HELLO

> 2026-10-21 凌晨。用户拍板"把这三个都修了：有不可用比没有更可怕"。
> 三个生态直连面的最大可用性阻塞各修一刀，全部带端到端/语义级测试。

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
- 注意：TLS 单测需证书材料，本批未做（rustls 测试证书生成留下一批）；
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
（$N 命名占位）同构。文本插值函数保留（fallback 面）。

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
| MySQL 既有 | mywire lib | 44/44 |
| RESP3 | resp lib（含 resp3 3 + hello 4 新增） | **186/186** |
| 编译门 | cargo check --lib --features pg-wire-tls | 0 error |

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
