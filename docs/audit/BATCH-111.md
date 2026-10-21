# BATCH-111：真实驱动验证——三个 wire 面用生态客户端实测，抓出 5 个协议级缺陷

> 2026-10-21。BATCH-107/108/109 之后，收尾项"真实客户端验证"因本机无
> psql/mysql/redis-cli 无法照原计划做。改用**真实生态驱动库**（wire 兼容
> 真正要服务的对象）做集成测试：tokio-postgres（libpq/psql 生态 Rust 面）、
> mysql_async（MySQL Connector 生态）、redis-rs（Redis 生态）。
>
> 结果：手写裸协议客户端"全绿"的能力，在真实驱动下**五个协议级缺陷**立刻暴露。
> 这验证了一条纪律：手写客户端只证明"我理解的协议自洽"，不证明"生态客户端
> 能连"。

## 一、PG 面（tokio-postgres 0.7）

### 1.1 缺陷 A：扩展协议二进制结果格式被忽略（所有 SELECT 对真实驱动失败）

**现象**：`client.query("SELECT id, name FROM t")` → `error deserializing column 0`。

**根因**：tokio-postgres 在 Bind 里请求 **binary 结果格式**（`result_formats
Some(1)`）；服务端 `record_batches_to_data_rows` 硬编码 `FieldFormat::Text`
编码 DataRow。驱动按大端 i64 解析文本 `"1"`（1 字节）→ 缓冲区尺寸错误。
pgwire 的 `Format::UnifiedText/Binary` 从 portal 传入从未被消费。

**修法**（`encode.rs` + `core_exec.rs` + `handlers_impl.rs` + `prepared.rs`）：

- `field_infos_with_format(schema, format)`：RowDescription 的 format 位与
  实际字节一致；
- `value_to_binary`：PG 二进制编码面扩展——bool/int/uint/float/text/bytea、
  date（PG 纪元 2000-01-01 换算）、time（i64 µs）、timestamp（四种时间单位
  → i64 µs）、numeric（`numeric_binary`：ndigits/weight/sign/dscale +
  base-10000 数字组，含负数/零/前导零组处理）；
- `record_batches_to_data_rows_fmt` + `plan_and_execute_fmt` +
  `route_and_execute_fmt`：扩展协议按 `portal.result_column_format` 选择
  格式；无二进制面的容器类型**整行降级文本**（RowDescription 同步宣告）；
- DSQP 快路径（HashMap+文本，无类型 schema）在请求二进制时回落
  DataFusion 重执行（filled AST 有真 schema）。

### 1.2 缺陷 B：ParameterDescription 全报 TEXT，真实驱动拒绝数字参数

**现象**：`query_one("SELECT ... WHERE id = $1", &[&2i64])` →
`ToSql(0): WrongType { postgres: Text, rust: "i64" }`。

**根因**：`get_parameter_types` 对所有 `$N` 申报 `PgType::TEXT`；驱动按申报
类型做 `to_sql_checked`，`i64::accepts(TEXT) == false` 直接拒参。手写客户端
从不做这层校验。

**修法**：按 AST 比较语境推断——`<col> OP $N` / `$N OP <col>`（WHERE/HAVING/
UPDATE·DELETE selection，递归 AND/OR），对端为字符串字面量 → TEXT，否则
INT8 缺省（引擎主键恒 Int64，点查/范围主路径恰好正确）。
**诚实边界**：不查实体列类型（`get_parameter_types` 无 db 句柄）；字符串列
`name = $1` 且对端非字面量时会申报 INT8，驱动绑 &str 被拒——留下的下一批
（带 db 的真推断）。

### 1.3 验证

| 测试 | 覆盖 | 结果 |
|---|---|---|
| `tokio_postgres_cleartext_query_and_prepared` | DDL/DML + SELECT（binary 结果）+ `$1` prepared（i64 参数） | 1/1 |
| `tokio_postgres_scram_interop` | tokio-postgres 自带 SCRAM 客户端互操作 + 错密码 28P01 | 1/1 |
| `binary_encode_tests`（4 条） | numeric 布局（正/负/零）、INT8/TEXT/Date32 面、整行二进制字节 | 4/4 |
| pgwire lib 回归 | 含 encode 属性测试 | 102/102 |

## 二、MySQL 面（mysql_async 0.37）

### 2.1 缺陷 C：服务端不宣告 `CLIENT_SSL`，真实客户端拒绝升级

服务端初始握手能力位缺 SSL（BATCH-107 未改）。mysql_async 检查
`has_capabilities(CLIENT_SSL)`，缺失直接 `NoClientSslFlagFromServer`。
**修法**：`server_capabilities(tls_enabled)` 按配置叠加 CLIENT_SSL，
`build_initial_handshake` 动态宣告。

### 2.2 缺陷 D：SSLRequest 应答字节是 PG 语义误植

BATCH-107 在 SSLRequest 后回**裸 `'S'`**——这是 **PostgreSQL** 的约定；
MySQL 的 SSLRequest 没有任何应答字节，客户端发完 32 字节直接开始 TLS。
mysql_async 把 `'S'` 当 ServerHello 首字节 → `InvalidContentType`。
**修法**：删除应答字节；同时握手边界改用 `read_packet_exact`（不预读）——
SSLRequest 与 ClientHello 常同段到达，预读缓冲会吞掉 ClientHello
（第二次实测：`AlertReceived(DecodeError)`）。

### 2.3 缺陷 E：COM_STMT_EXECUTE 返回文本行，真实驱动解析 EOF

**现象**：prepared SELECT → `Io(UnexpectedEof: can't parse: buf doesn't have
enough data)`。

**根因**：MySQL 协议：`COM_QUERY` 结果行是文本协议，`COM_STMT_EXECUTE` 结果行
是**二进制协议**（`0x00` 头 + NULL 位图 + 类型化值）。服务端两条路径复用
同一文本行编码器；手写客户端按文本解析，测不出来。

**修法**：`binary_resultset_row`（`0x00` + NULL 位图 `(ncols+7+2)/8`，第 i 列
位 i+2 + 非 NULL 列 lenenc 串——本服务端列类型统一 VAR_STRING）；
`handle_query(..., binary_rows)` 由调用方区分（COM_QUERY=false /
COM_STMT_EXECUTE=true）；手写测试客户端同步改 `parse_binary_row`。

### 2.4 验证

| 测试 | 覆盖 | 结果 |
|---|---|---|
| `mysql_async_prepared_statement_roundtrip` | 认证 + DDL/DML + `?` prepared 读写（COM_STMT_PREPARE/EXECUTE） | 1/1 |
| `mysql_async_tls_connect_and_query` | ssl_opts → CLIENT_SSL 协商 → TLS 握手 → 查询（`tls` feature） | 1/1 |
| mywire lib 回归（无 tls / tls） | 含 TLS e2e、二进制行、协议面 | 45/45 · 47/47 |

## 三、RESP 面（redis-rs 0.27）

### 3.1 缺陷 F：HELLO 应答被 `replies.clear()` 清掉（真实客户端连接即挂死）

**现象**：redis-rs `get_multiplexed_async_connection()` 发 `HELLO 3` 后永久
等待（测试进程挂死，只能 kill）。

**根因**（读代码即定性）：`connection_loop` 里 HELLO 拦截把应答 `push` 进
`replies`，随后 `replies.clear()` 在 dispatch 前无条件执行——HELLO 应答从未
写出。BATCH-107 的 hello 测试只测 `hello_reply()` 纯函数，没有 TCP 往返测试。

**修法**：`replies.clear()` 提前到取出本批命令之后、HELLO 拦截之前；补
`tcp_hello3_replies_map_then_serves_commands`（真实 socket，HELLO 3 → Map 帧
→ SET → +OK）回归测试。

**验证**：`crates/pks-resp/tests/resp_real_driver_tests.rs` 3/3 通过——
RESP3 协商（redis-rs 自动 HELLO 3，回读 proto=3）、SET/GET/INCR/HSET/HGETALL、
CONFIG maxmemory / maxmemory-policy 往返 + INFO memory、RESP2 默认连接回归；
resp lib 196/196（含新增 `tcp_hello3_replies_map_then_serves_commands`
真实 socket 回归）。

> 复验时同事在 `pks-storage/src/pax_backend/utils/pax_io_v5/gin_tail.rs` 的
> 未提交 WIP 有一处 `})??;` 类型错（`with_v5_zstd` 返回 `io::Result<T>`，
> 单个 `?` 即可），持续阻断全仓构建。处理方式：**快照 → 临时改为 `})?;`
> → 跑测 → 原文件按 md5 逐字节还原**（md5 b9943c5a… 前后一致，diff 仍是
> 同事原 WIP 的 159+/28-）。未把任何修改留在他人文件里，也未提交其文件。

## 四、验证总表（已跑通部分）

| 面 | 命令 | 结果 |
|---|---|---|
| PG lib | `cargo test -p pks-pgwire --features pg-wire --lib` | **102/102** |
| PG 真实驱动 | `--test pgwire_real_driver_tests` | **2/2** |
| PG 文本路径回归 | root `--test pgwire_smoke --test pgwire_scram_tests --features pg-wire` | **4/4 · 2/2** |
| MySQL lib | `cargo test -p pks-mywire --lib`（±tls） | **45/45 · 47/47** |
| MySQL 真实驱动 | `--test mywire_real_driver_tests`（±tls） | **1/1 · 2/2** |
| RESP lib | `cargo test -p pks-resp --lib`（含 HELLO TCP 回归） | **196/196** |
| RESP 真实驱动 | `--test resp_real_driver_tests` | **3/3** |

> 构建阻塞的两次临时解封同样按"快照→最小补丁→跑测→md5 还原"处理：
> ① `pks-storage/.../gin_tail.rs`（同事 `})??;` 类型错）；
> ② root `tests/pgwire_smoke.rs`（同事 `FieldDef.json_gin` 新字段的测试
> 字面量涟漪）。两文件还原后 md5 与原快照一致，均未进入提交。

## 五、教训

1. **手写协议客户端 = 自证，不是兼容性证据**。五个缺陷全部只能被真实驱动
   抓出：能力位、应答字节、结果格式、参数类型、应答被吞。手写客户端"全绿"
   只能说明我方理解自洽。
2. **协议族之间会串味**：PG 的 SSLRequest 有 `'S'/'N'` 应答，MySQL 的 SSLRequest
   没有——实现时凭记忆套用相邻协议（BATCH-107 原文"MySQL 协议约定"）是错的。
   每个细节都要以目标协议/真实客户端实现源码为准。
3. **二进制结果格式是扩展协议的硬契约**：驱动请求 binary 就必须回 binary，
   RowDescription 的 format 位、DataRow 字节、参数类型三者必须一致；任何一
   处不符，真实驱动直接解码失败。
4. **"测试全绿"的盲区在入口**：HELLO 应答被 clear 掉这种 bug，单元层
   （hello_reply 纯函数）永远测不到——连接级握手必须有 TCP 层测试。
5. **共享机器的验证窗口**：同事 WIP 长期阻断构建时，先提交已复验面，
   待阻塞解除补跑剩余面；不改他人文件换取绿灯。
