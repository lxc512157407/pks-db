# sql_compat 模块审核报告

2026-08-06  ZCode  基线 commit: HEAD

## 0. 范围与基线

| 项 | 内容 |
|----|------|
| **审核范围** | `src/sql_compat/` 下 10 个生产文件：mod.rs / functions.rs / handler.rs / parser.rs / translator.rs / translator_filters.rs / date_functions.rs / decimal_functions.rs / array_enum_uuid_functions.rs / spatial_functions.rs |
| **未审内容** | 同目录下 `*_test*` / `tests/` 等测试文件 |
| **代码基线** | HEAD（审核期间未锁定独立 commit；行号以本次 Read 结果为准） |
| **核验方式** | 单人审核 + 逐文件精读；grep 全仓引用点确认可达性；AUDIT-SOP §1.1 第二人复核留空（需后续补做） |
| **Feature 背景** | 整个 `sql_compat` 模块受 `#[cfg(feature = "sql-compat")]` 控制；`Cargo.toml:50` 的 `default = ["gpu", "distributed"]` 未包含 `sql-compat`，因此默认编译不包含本模块。子模块 `functions.rs`、`date_functions.rs`、`decimal_functions.rs`、`array_enum_uuid_functions.rs` 进一步受 `#[cfg(feature = "datafusion-integration")]` 门控。所有 🔴/🟠 结论均标注"当前不可达（默认构建）"或"当前可达"。 |

## 1. 保留勿动(经典组件)

| 组件 | file:line | 为什么是对的,不要动 |
|------|-----------|---------------------|
| `spatial_functions::try_translate_spatial_expr` + `parse_box_string` | `spatial_functions.rs:50-298` | 空间表达式转译链路完整：ST_* 函数 / PostGIS 操作符（`&&` / `<@`）/ BOX 字符串解析均有一致单测覆盖，且 `translator_filters.rs:70` 已在 AND 递归中正确接入。未发现 correctness / 性能问题。 |
| `translator_filters::translate_plain_expr` | `translator_filters.rs:82-119` | 此前版本静默丢弃 IN/LIKE/NOT 表达式（旧代码 `_ => {}`），当前版本显式返回 Err 交 DataFusion 兜底，fail-loud 方向正确。 |

## 2. 必须修 (🔴)

本节无结论。经逐文件精读与引用点 grep，未发现当前可达（默认构建 + sql-compat 开启）且高影响的 correctness / security 缺陷。

## 3. 应该修 (🟠)

### 🟠-1 `ArrayUdf` 统一签名 `uniform(2, Utf8)` 与 5 个子函数实际参数不匹配

**【现象】** `array_enum_uuid_functions.rs:269-270`

```rust
signature: Signature::uniform(2, vec![DataType::Utf8], Volatility::Immutable),
```

该签名被 5 个函数共用：`is_valid_enum` / `array_length` / `array_get` / `array_contains` / `generate_uuid`。

**【根因】** 5 个函数实际参数需求不同：
- `array_length_impl`：1 个参数（`Utf8`）→ `args.len() != 1` 时直接返回错误
- `generate_uuid_impl`：0 个参数 → `!args.is_empty()` 时直接返回错误
- `array_get_impl`：2 个参数，类型为 `Utf8 + Int64` → 签名要求第二个参数也为 `Utf8`，DataFusion 类型检查阶段即拒绝

DataFusion 按 `Signature` 做参数数量 / 类型静态校验，签名与实际实现不一致时，函数**完全不可调用**。

**【验证门已过（反证尝试）】**

| 动作 | 结果 |
|------|------|
| grep `register_udf(create_array_length_udf` / `register_udf(create_generate_uuid_udf` | 命中 `datafusion/context.rs:597-601`，确认注册点在 `datafusion-integration` 构建下必执行 |
| 阅读 `datafusion/context.rs:597-601` 周围代码 | 注册发生在 `SessionContext::new()` 路径，无额外 feature gate |
| 构造反例：`SELECT ARRAY_LENGTH(arr) FROM t` | DataFusion 解析后按签名要求 2 个 Utf8 参数，1 个参数报 arity error；`array_length_impl` 本体永远收不到调用 |

结论成立，推翻失败。

**【影响面】** 启用 `datafusion-integration`（或 `sql-full`）后：
- `array_length`、`generate_uuid` 因参数数量不符，**完全不可调用**
- `array_get` 因第二参数类型要求不符，**完全不可调用**
- 仅 `is_valid_enum` 和 `array_contains` 的签名碰巧正确（2 × Utf8）

影响面限于 DataFusion 执行路径；纯 DSQP 转译路径（`#[cfg(not(feature = "datafusion-integration"))]`）不涉及 UDF 签名，不受影响。

**【修复方向】** 为每个函数定义独立的 `ScalarUDFImpl` struct，使用正确 `Signature`：
- `array_length`：`Signature::exact(vec![DataType::Utf8], ...)`
- `generate_uuid`：`Signature::exact(vec![], ...)`
- `array_get`：`Signature::exact(vec![DataType::Utf8, DataType::Int64], ...)`
- `is_valid_enum` / `array_contains`：保持现有 `uniform(2, Utf8)` 或显式 `exact([Utf8, Utf8])`

**【工作量】** 中（约 5 个 struct，可复制现有 `DateAddUdf` pattern）

**【副作用】** 无；仅修正注册信息，不改变运行时逻辑。

---

### 🟠-2 `DATE_ADD` / `DATE_SUB` 使用 365/30 近似算术且输入校验不足

**【现象】** `date_functions.rs:94-96`

```rust
let days_since_epoch = (year as i64 - 1970) * 365
    + (month as i64 - 1) * 30
    + (day as i64 - 1);
```

逆运算 `date_functions.rs:123-125`：

```rust
let new_year = 1970 + (new_days / 365);
let new_month = ((new_days % 365) / 30) + 1;
let new_day = (new_days % 30) + 1;
```

**【根因】** 手写简化日期算术，假设每年恒 365 天、每月恒 30 天，忽略闰年与月份实际天数。同时 `date_functions.rs:86-90` 仅校验 `day == 0 || day > 31` 与 `month == 0 || month > 12`，不校验当月最大天数（如 `2024-02-30`、`2024-04-31` 会通过校验）。

**【验证门已过（反证尝试）】**

| 动作 | 结果 |
|------|------|
| 代入 `DATE_ADD('2024-02-28', '1 DAY')` | `days_since_epoch = 54*365 + 1*30 + 27 = 19827`；`new_days = 19828`；`new_year = 2024`；`new_month = (19828%365=118)/30+1 = 4`；`new_day = 19828%30+1 = 29` → 结果 `2024-04-29`。正确值（2024 为闰年）应为 `2024-02-29`。相差 59 天。 |
| 代入 `DATE_ADD('2024-02-30', '0 DAY')` | 校验通过（day=30 ≤ 31），`days_since_epoch = 19829`，逆算得 `2024-03-30`。无效日期被静默映射为另一个无效但"看起来合法"的日期。 |
| 查阅 `date_functions.rs` 模块 doc（line 3） | "提供**完整的**日期时间SQL函数支持" — 与实现声称"简化版本"（line 93 注释）矛盾。 |

结论成立，推翻失败。

**【影响面】** 启用 `datafusion-integration` 后，所有 `DATE_ADD` / `DATE_SUB` 调用均可能返回错误日期。跨月、跨年、闰年 2 月场景系统性偏离。当前默认构建不可达。

**【修复方向】** 使用 `chrono`（项目已依赖，见 `Cargo.toml:99`）做真实日期算术：
```rust
let date = chrono::NaiveDate::from_ymd_opt(year, month, day)?;
let result = date + chrono::Duration::days(value);
```
同时用 `chrono::NaiveDate` 的合法性校验替代手写 `day > 31` 检查。

**【工作量】** 小（约 20 行核心逻辑替换）

**【副作用】** 现有单元测试 `test_date_add_basic`（`2024-07-11 + 7 day`）恰好不跨月，测试仍通过；需补充跨月 / 闰年 / 无效日期用例。

---

### 🟠-3 `DECIMAL_*` 函数使用 `f64` 但模块文档标注"高精度"

**【现象】** `decimal_functions.rs:58-59`（`decimal_add_impl`）

```rust
let a_f64 = a.parse::<f64>().unwrap_or(0.0);
let b_f64 = b.parse::<f64>().unwrap_or(0.0);
let result = a_f64 + b_f64;
```

`decimal_sub_impl`（line 88-89）、`decimal_mul_impl`（line 118-119）、`decimal_div_impl`（line 148-149）同理，全部使用 `f64` 中间表示。

**【根因】** 模块 doc comment（line 3）声明"提供**高精度**的Decimal数学运算函数"，但实现用 IEEE 754 binary64，典型精度损失场景：`0.1 + 0.2 = 0.30000000000000004`。

**【验证门已过（反证尝试）】**

| 动作 | 结果 |
|------|------|
| grep `decimal_add_impl` / `decimal_sub_impl` / ... 在 `src/` 全仓调用点 | 仅在 `functions.rs` 重新导出、`decimal_functions.rs` 单测、`datafusion/context.rs` 注册 UDF 三处出现；无业务代码绕过实现直接调用 |
| 代入 `DECIMAL_ADD('0.1','0.2')` | `0.1_f64 + 0.2_f64 = 0.30000000000000004`，格式化输出非 `0.3` |

结论成立，推翻失败。

**【影响面】** 财务 / 金融 / 精确计算场景静默精度损失。当前默认构建不可达。

**【修复方向】** 引入 `rust_decimal::Decimal` 或 `bigdecimal::BigDecimal`（项目目前未依赖，需 `Cargo.toml` 加 optional dep）。实现改为：
```rust
let a = Decimal::parse_str(a).unwrap_or_default();
let b = Decimal::parse_str(b).unwrap_or_default();
let result = a + b;
```

**【工作量】** 小

**【副作用】** 输出格式从 `format!("{}", result)` 自动适配 Decimal 的 Display，调用方（UDF wrapper）无需变更。

---

### 🟠-4 DDL 无操作返回 `success: true`，客户端无法区分"已执行"与"已接收"

**【现象】** `mod.rs` 四处 DDL handler 均返回成功响应，但实际未执行任何持久化操作：

- `mod.rs:142-149` `CREATE INDEX` → `"CREATE INDEX 操作已接收（索引创建功能待实现）"`
- `mod.rs:168-175` `TRUNCATE TABLE` → `"TRUNCATE TABLE 操作已接收（表清空功能待实现）"`
- `mod.rs:217-225` `ALTER TABLE` → `"ALTER TABLE 操作已接收（表修改功能待实现）"`
- `mod.rs:228-238` `CREATE TABLE` → `"CREATE TABLE 操作已接收（请使用 HTTP POST /schema API 创建表）"`

四者共同特征：`success: true`、`rows: []`、`message` 含"待实现"。

**【根因】** DDL 路由尚未接入 PKS-DB 底层 schema 管理 / 存储引擎。handler 选择乐观返回，但未在协议层标记为"partial success"或"accepted-but-noop"。

**【验证门已过（反证尝试）】**

| 动作 | 结果 |
|------|------|
| grep `handle_ddl_statement` 调用点 | 仅 `mod.rs:115` 一处调用；无测试覆盖这些 DDL handler |
| 阅读 `SqlResponse` 结构（`mod.rs:48-54`） | 仅 `success / rows / message / execution_time_us` 四个字段，无 `accepted` / `dry_run` 等中间状态 |
| 手动追踪 `POST /sql` 请求（`handler.rs:47-84`） | `sql-compat` 路径最终走到 `SqlCompatPlugin::execute` → `handle_ddl_statement`，`datafusion-integration` 路径由 `PksSqlRouter` 自行处理，但 sql_compat 插件独立暴露 DDL handler |


**【影响面】** 启用 `sql-compat` 后，客户端（Dashboard / CLI / MCP）收到 `success: true` 后：
- 认为表 / 索引已创建，后续查询返回"表不存在"
- 幂等重试会重复发送相同 DDL
- `TRUNCATE TABLE` 返回 true 但数据未清空，后续查询仍返回旧数据，严重误导业务逻辑

当前可达（`sql-compat` 不依赖 `datafusion-integration`）。

**【修复方向】** 二选一：
1. **短期**：将上述 4 类 DDL 的 `success` 改为 `false`，`message` 改为明确错误码（如 `DDL_NOT_IMPLEMENTED`），要求客户端走 `/schema` API。
2. **长期**：接入真实 schema 管理（`POST /schema` 或 DataFusion `CREATE TABLE` 逻辑），使 DDL 真正落盘。

**【工作量】** 小（短期方案 10 分钟；长期方案需评估 schema API 范围）

**【副作用】** 短期方案会破坏现有调用方的"成功"假设，需同步更新 Dashboard / CLI 的错误处理。

---

### 🟠-5 `SHOW TABLES` 使用字符串 `contains` 匹配，可被 SQL 字面量 hijack

**【现象】** `mod.rs:179-180`

```rust
_ if matches!(statement, Statement::Query(_))
    && sql.to_lowercase().contains("show tables") =>
```

该 arm 在 `handle_ddl_statement` 的 `match statement` 中优先级高于 catch-all `_ =>`，但 guard 仅检查原始 SQL 字符串是否包含子串 `"show tables"`。

**【根因】** 用裸字符串包含匹配代替 AST 精确识别。未排除注释、字符串字面量内的 `show tables`。

**【验证门已过（反证尝试）】**

| 动作 | 结果 |
|------|------|
| 构造 payload：`SELECT * FROM users WHERE name = 'show tables'` | `sql.to_lowercase()` = `select * from users where name = 'show tables'`，`contains("show tables")` 为 true；sqlparser 解析为 `Statement::Query`，满足 guard |
| 构造 payload：`SELECT * FROM users -- show tables` | 同上，注释中的子串触发匹配 |
| grep `Statement::ShowTables` 在 `src/sql_compat/` | 零命中，确认模块未使用 sqlparser 的专用 AST（若版本支持） |

结论成立，推翻失败。

**【影响面】** 启用 `sql-compat` 后，攻击者（或误用的动态 SQL 构造）可将任意 `SELECT` 查询替换为列出全库表名的结果。查询结果被篡改，但危害限于"表名枚举"，不涉及数据泄露（表名本身不敏感）。当前可达。

**【修复方向】** 用 `matches!(statement, Statement::ShowTables { .. })` 或 sqlparser 版本提供的专用 AST 节点替代字符串匹配。若 sqlparser 版本不支持 `ShowTables`，则改用解析后的 `statement` 结构精确判断，而非原始 `sql` 字符串。

**【工作量】** 小

**【副作用】** 若 sqlparser 版本确实没有 `ShowTables` variant，需确认 `SHOW TABLES` 在不同 dialect 下的 AST 形态（可能被解析为 `Statement::Query` 或 `Statement::Execute`），可能需要 dialect-specific 处理。

## 4. 可以修 (🟡) / 暂不动 (⚪)

### 🟡-1 `extract_object_name` / `extract_column_name` 多份实现（已过时）

**原报告声称**：`mod.rs` 定义了 `extract_object_name`（line 22）和 `extract_column_name`（line 268），属于文件级死代码。

**2026-08-07 100% 源码复核**：这两个函数**不在 `mod.rs` 中**（当前 `mod.rs` 仅 271 行，不含这些函数）。实际分布在：
- `parser.rs:68-78`：`pub fn extract_object_name`（被 parser.rs 测试使用）
- `translator.rs:62-72`：`fn extract_object_name`（私有，被 translator.rs:26,79 调用）
- `translator_filters.rs:166-176`：`pub fn extract_column_name`（被 spatial_functions.rs 调用）
- `translator_filters.rs:143-163`：`pub fn extract_expr_value`（被 spatial_functions.rs 和 translator.rs 调用）

**结论**：所有函数均被调用，非死代码。原报告基于错误文件位置，本 finding 标记为**过时**。

### 🟡-2 `INSERT` 多行值列数不匹配时静默跳过

`translator.rs:158`（单行分支）和 `translator.rs:174`（多行分支）：

```rust
if let Some(value) = values.get(i) {
    data.insert(col.clone(), value.clone());
}
```

当 `VALUES` 提供的表达式数量少于 `INSERT` 指定列数量时，多余列被静默跳过；当 VALUES 多于列时，多余值被静默丢弃。sqlparser 不强制校验列值数匹配（这是存储引擎的责任），因此该路径可达。

建议：在 `translate_insert` 入口处校验 `columns.len() == row_values.len()`，不匹配时返回 Err，让 DataFusion 兜底报错。

### 🟡-3 `DATE_SUB` 畸形间隔字符串（已修复）

**原报告声称**：`date_functions.rs:157-158` 在 `interval_parts.len() != 2` 时静默调用 `date_add_impl(args)` 返回原日期。

**2026-08-07 100% 源码复核**：当前代码已修复为显式返回错误：

```rust
if interval_parts.len() != 2 {
    return Err(exec_error(
        "DATE_SUB interval format must be '<value> <unit>'".to_string(),
    ));
}
```

**结论**：原 finding 已不成立，标记为**已修复**。

### 🟡-4 `SELECT * FROM t OFFSET N` 无 `LIMIT` 时默认上限 1_000_000 行

`translator.rs:326`：

```rust
let limit_val = limit
    .as_ref()
    .and_then(expr_to_u64)
    .unwrap_or(MAX_LIMIT) // 仅 OFFSET 时默认上限
    .min(MAX_LIMIT);
```

`MAX_LIMIT = 1_000_000`（`translator.rs:403`）。若客户端仅传 `OFFSET 0` 不传 `LIMIT`，DSQP 后端将尝试物化最多 100 万行。对大表存在 OOM 风险。

建议：当仅提供 `OFFSET` 无 `LIMIT` 时，要求后端分页 / 返回错误，而非默认全表上限。

### 🟡-5 `extract_expr_value` 对无法解析的数字字面量静默归零

`translator_filters.rs:150-152`：

```rust
json!(n.parse::<f64>().unwrap_or(0.0))
json!(n.parse::<i64>().unwrap_or(0))
```

sqlparser 的 `Value::Number` 可能包含 `1e3`、`0x10`（方言相关）等科学计数法 / 十六进制形式。`parse::<i64>` 对此会失败，静默归零；`parse::<f64>` 对整数字面量成功，但用户预期为整型，后续 `$gt / $lt` 等范围比较在 DSQP 后端可能因类型不一致（number vs integer）被忽略。

建议：对解析失败返回 Err，交 DataFusion 处理；或在 `WHERE` 过滤层标准化为 `serde_json::Value::Number`  preserving sqlparser 原文。

## 5. 系统性观察(上帝视角)

### 5.1 Feature gate 导致 sql_compat 当前"看起来完整但实际不可达"

`Cargo.toml:50` 的 `default = ["gpu", "distributed"]` 未包含 `sql-compat`，更未包含 `datafusion-integration`。这意味着：
- `src/sql_compat/` 整个目录在 `cargo build --release`（默认 features）下**不参与编译**
- `src/mcp/http_sql.rs:6`、`src/mcp/http.rs:112`、`src/mcp/admin/export.rs:183` 等调用点同样不编译

模块内代码审查时看到的"问题"在当前仓库状态均**不可达**。但模块设计意图是供用户显式启用 `sql-full = ["sql-compat", "datafusion-integration"]` 时使用。因此审核结论应标注"当前不可达（默认构建）"，而非"死代码"。

### 5.2 UDF 签名与实现不同步的架构风险

`array_enum_uuid_functions.rs` 采用"一个 struct + 函数指针"模式（`udf_impl::ArrayUdf`），优点是减少模板代码；缺点是**签名与实现脱耦**，编译器无法在 `new("array_length", array_length_impl)` 调用点校验参数一致性。当前 5 个函数中有 3 个签名错误（🟠-1）。

建议：要么为每个函数手写独立 `ScalarUDFImpl`（增加 ~40 行代码，但类型安全）；要么在 `new()` 时引入运行时断言（`assert_eq!(func.expected_arity(), name)` 等），至少让测试能捕获。

### 5.3 注释/文档与实际实现一致性较差

- `date_functions.rs:3` — "**完整的**日期时间SQL函数支持" vs 实际 365/30 近似算术（🟠-2）
- `decimal_functions.rs:3` — "**高精度**的Decimal数学运算函数" vs 实际 `f64`（🟠-3）
- `mod.rs:3` — "支持 14+ SQL 方言" vs `parser.rs:12` 仅硬编码 PostgreSQL + MySQL 双方言回退

建议：模块级 doc comment 应声明"简化实现 / 子集支持"，避免后续审核者 / 用户被文档误导。

## 6. 优先级矩阵

| 编号 | 结论 | 必要性 | 工作量 | ROI | 依赖 |
|------|------|--------|--------|-----|------|
| 🟠-1 | ArrayUdf 签名不匹配 | 高（3 函数完全不可用） | 中 | 中 | 无 |
| 🟠-4 | DDL no-op 返回 success:true | 高（API 正确性） | 小 | 高 | 无 |
| 🟠-5 | SHOW TABLES 字符串匹配 hijack | 中（查询篡改） | 小 | 高 | 需确认 sqlparser AST |
| 🟠-2 | DATE_ADD 近似算术 | 中（数据正确性） | 小 | 高 | 依赖 chrono（已引入） |
| 🟠-3 | DECIMAL f64 精度损失 | 中（财务场景） | 小 | 中 | 需新增 decimal crate dep |
| 🟡-2 | INSERT 列数不匹配静默跳过 | 低（边缘场景） | 小 | 中 | 无 |
| 🟡-4 | OFFSET 默认 1M 行上限 | 低 | 小 | 中 | 需业务确认合理上限 |
| 🟡-5 | 数字字面量解析归零 | 低 | 小 | 中 | 无 |
| 🟡-1 | mod.rs 死代码（已过时） | — | — | — | 实际分布在 4 文件，均被调用 |
| 🟡-3 | DATE_SUB 畸形间隔静默 noop（已修复） | — | — | — | 当前代码已返回 Err |

**推荐修序**：🟠-4 → 🟠-5 → 🟠-1 → 🟠-2 → 🟠-3 → 🟡-2 → 🟡-4 → 🟡-5（🟡-1 已过时，🟡-3 已修复）

## 附:反证尝试记录

| 结论编号 | file:line | 反证动作(具体) | 结果 |
|----------|-----------|----------------|------|
| 🟠-1 | `array_enum_uuid_functions.rs:269-270` | grep `register_udf(create_array_length_udf` / `register_udf(create_generate_uuid_udf` 确认注册点；构造 `SELECT ARRAY_LENGTH(arr) FROM t` 反例 | 推翻失败 → 保留 |
| 🟠-2 | `date_functions.rs:94-125` | 手算 `DATE_ADD('2024-02-28','1 DAY')`；代入 `2024-02-30` 校验；对比模块 doc "完整的日期时间SQL函数支持" | 推翻失败 → 保留 |
| 🟠-3 | `decimal_functions.rs:58-59` | grep 全仓调用点确认无绕过；REPL 运行 `0.1_f64 + 0.2_f64` | 推翻失败 → 保留 |
| 🟠-4 | `mod.rs:142-238` | grep `handle_ddl_statement` 确认仅 1 调用点；阅读 `SqlResponse` 结构确认无中间状态字段；追踪 `POST /sql` handler 路径 | 推翻失败 → 保留 |
| 🟠-5 | `mod.rs:179-180` | 构造 `SELECT * FROM users WHERE name = 'show tables'`；grep `Statement::ShowTables` 在 `src/sql_compat/` | 推翻失败 → 保留 |
| 🟡-1 | `mod.rs`（原声称 line 22/268） | 精读 mod.rs（271行）确认无 `extract_object_name`/`extract_column_name`；grep 全仓发现分布在 parser.rs:68 / translator.rs:62 / translator_filters.rs:143/166，均被调用 | 原结论过时 → 标记过时 |
| 🟡-3 | `date_functions.rs:157-160` | 原声称 `len()!=2` 时静默返回原日期；实际代码已修复为 `return Err(exec_error(...))` | 已修复 → 标记已修复 |
