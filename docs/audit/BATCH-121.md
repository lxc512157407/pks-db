# BATCH-121：mywire 二进制结果行类型保真——DF 臂列声明与值区编码错位（真实驱动实测）

> 2026-10-22/23。三生态缺口代码核验会话发现并修复；交叉验证全程 file:line +
> 旧码 worktree 实测 + 修复后同测试回归，非纯静态推断。

## 一、缺陷：DF 臂 EXECUTE 二进制行「声明 LONGLONG、值区 lenenc 串」（🟠 真实驱动必炸 → 已修）

**现象**：mysql_async（Connector 生态 Rust 驱动）对表达式投影 SELECT 走
COM_STMT_EXECUTE 二进制协议读结果报
`Io(Io(Custom { kind: UnexpectedEof, error: "can't parse: buf doesn't have enough data" }))`。
JDBC/Connector 系 ORM 的非裸列查询（表达式/函数/运算投影）全中招。

**根因**（BATCH-107/BATCH-111 两批叠加的复合缺陷）：

- BATCH-107 起，EXECUTE 结果集列定义按 Arrow 类型声明具体类型码
  （`arrow_type_to_colmeta`：Int64→LONGLONG / Float64→DOUBLE / Timestamp→DATETIME）；
- BATCH-111 修复「EXECUTE 误发文本行」时，`binary_resultset_row` 值区按
  「本服务端列类型统一 VAR_STRING」的假设一律编码 lenenc 字符串——该假设
  只对 **DSQP 快路径臂**成立（`try_router_fast_path` 的 DSQP 臂列声明确实是
  `ColMeta::text` = VAR_STRING，lenenc 与声明一致，驱动能读）；
- **DF 臂**（表达式/复杂投影，`is_complex_statement` 判复杂→router 返
  DataFusion batches）列声明是 `arrow_type_to_colmeta` 的具体类型码，
  值区却仍是 lenenc——声明与值区错位。mysql_common 按 LONGLONG 声明
  `checked_eat_i64_le` 定长读 8 字节：lenenc 值 <8B 报 io 错；≥8B 时把
  长度字节+ASCII 前缀当 i64 读出垃圾（**静默错值**，比报错更恶劣）。

**为何 BATCH-111 真实驱动测试当时是绿的**：`mysql_async_prepared_statement_
roundtrip` 只测 `SELECT id`（裸列→快路径→VAR_STRING 臂），恰好测不出 DF 臂。
本批以 BATCH-111 提交点（8fbb9beb0）干净 worktree 实测探针复现了 DF 臂报错，
并解释了该测试的历史绿灯——「旧码测试过」与「缺陷存在」不矛盾。

## 二、修法（值区与声明同源，结构上不可能再错位）

- `exec.rs`：新增 `Cell` 双形态（`text` 文本面 + `bin` 二进制面预编码值）；
  `binary_value` 按列声明类型产出官方 Binary Protocol 编码——整数族定长
  小端、Float32/64 IEEE754 小端、DATE/DATETIME/TIME 变长尾零截断（含
  Howard Hinnant civil_from_days 历法换算，负域/闰年锚定）；`encode_row`
  一次产出双形态，快路径 DSQP 臂与 SHOW 族保持 `Cell::text_cell`（bin=None
  → 按 lenenc 编码，与 VAR_STRING 声明天然一致）。
- `protocol.rs`：新增 `binary_encode_i64/f64/date/datetime/time` 五原语 +
  `UNSIGNED_FLAG`；`binary_resultset_row` 改按 `Cell` 写行——`bin=Some`
  直写预编码值，`bin=None` 落 lenenc 文本。
- `arrow_type_to_colmeta`：无符号 Arrow 类型（UInt8/16/32/64）列声明加
  `UNSIGNED_FLAG`（驱动按 `flags & UNSIGNED_FLAG` 选 u64 解码）。

## 三、交叉验证证据链（可信度依据）

| # | 证据 | 结果 |
|---|---|---|
| 1 | mysql_common 0.37.3 `row/mod.rs:280` + `value/mod.rs:399` + `io.rs eat_num!` | 行解串按 EXECUTE 列定义分派；LONGLONG=定长 8B 消费 |
| 2 | mysql_async 0.37 `queryable/mod.rs:85` + `routines/helpers.rs:126` | 驱动用 EXECUTE 应答列定义（非 PREPARE 的）解行 |
| 3 | 字节级反例单测（serve_tests batch118） | lenenc "2" 喂 LONGLONG 声明 → 不足 8B 必 io 错；"12345678" → 读出 3978425819141910792 垃圾值 |
| 4 | BATCH-111 提交点 worktree 实测（probe_df_arm） | 旧码 DF 臂报 `buf doesn't have enough data`；快路径臂 ok——缺陷边界实证 |
| 5 | 修复后同探针 | PROBE-BIN-DF ok Some(2)；快路径回归 ok |

## 四、验证与回归

- 新增回归：`mysql_async_df_arm_prepared_binary_typing`（真实驱动，DF 臂
  表达式投影 + 快路径裸列双断言）——BATCH-111 测试面的盲区补齐；
- `serve_tests` batch118 三测试：二进制行字节级（LONGLONG/DOUBLE/lenenc/
  NULL 位图偏移/DATETIME 7B 截断）、时间编码器（µs 变体/DATE/TIME 恒正号
  0 天）、civil 历法回环（20383/20748、1970-01-01、1969-12-31、2000-02-29）；
- `exec.rs` binary_value_typed_encoding：RecordBatch 端到端（Int64/Float64/
  Utf8 NULL/Timestamp(µs)→11B DATETIME）;
- 回归面：pks-mywire lib **52/52**、real_driver **2/2**（修复前同测试在
  BATCH-111 点实测报错，修复后 ok）；`cargo check -p pks-mywire` 零新警告。

## 五、诚实边界（遗留面）

- **caching_sha2 full path 不做**（README 边界列维持）：客户端坚持 RSA
  公钥加密通道时无法降级，需明文口令通道或 native 切换；
- prepare 应答列定义（`ColMeta::text` 粗估）与 EXECUTE 结果列定义（具体
  类型码）仍不一致——v1 已知边界（BATCH-111「DDL 后列变不自洽」）未动，
  驱动按 EXECUTE 应答解行不受影响，但 FieldList/预读型客户端可能感知；
- Arrow 无对应 MySQL 类型码的类型（Vector/List/嵌套容器）兜底 VAR_STRING
  （lenenc 文本）——声明与值区一致，行为正确，仅类型语义损失；
- DATETIME 二进制面不带时区（UTC 基准渲染），与文本面 `value_to_text`
  口径同源；timestamptz 的会话时区渲染属 plan65 时区深水区，不在本批。
